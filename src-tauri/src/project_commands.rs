//! Tauri commands for the Project metadata layer: the IPC seam the
//! frontend `src/state/projectStore.tsx` calls. Thin wrappers around pure `_impl`
//! helpers (testable without a Tauri runtime; see tests below), which in turn wrap
//! the `project_ops` state machine. Each mutation returns the updated `Project` so
//! the frontend reconciles to the authoritative state (no optimistic drift).
//!
//! Wire format is the camelCase serde mirror in `types`, matching the shape of the
//! TS `Project` in `src/types/primitives.ts`.

use crate::history::Step;
use crate::project_ops;
use crate::types::{
    BufferRange, InsertAt, Marker, MarkerBehavior, MarkerType, Note, NoteTarget, Project,
    ProjectStatus, ScopedSettings, Segment, Take, TakeOwnershipId, TakeRef, TakeState,
};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::RwLock;
use tauri::{Manager, State};

/// Serializes project-context mutations that can retarget or invalidate transcript
/// storage. The sequence is odd for the complete mutation transaction, including
/// transcript fencing and heavy filesystem work, so lock-free readers either see
/// one coherent project/directory pair or an explicit transition.
pub struct ProjectLifecycle {
    mutation: tokio::sync::Mutex<()>,
    sequence: AtomicU64,
}

impl ProjectLifecycle {
    pub fn new() -> Self {
        Self {
            mutation: tokio::sync::Mutex::new(()),
            sequence: AtomicU64::new(0),
        }
    }

    pub async fn lock_exclusive(&self) -> ProjectLifecycleLock<'_> {
        ProjectLifecycleLock {
            lifecycle: self,
            guard: self.mutation.lock().await,
        }
    }

    pub fn stable_sequence(&self) -> Result<u64, ()> {
        let sequence = self.sequence.load(Ordering::SeqCst);
        if sequence % 2 == 0 {
            Ok(sequence)
        } else {
            Err(())
        }
    }

    pub fn is_still_stable(&self, observed: u64) -> bool {
        observed % 2 == 0 && self.sequence.load(Ordering::SeqCst) == observed
    }
}

pub struct ProjectLifecycleLock<'a> {
    lifecycle: &'a ProjectLifecycle,
    guard: tokio::sync::MutexGuard<'a, ()>,
}

impl<'a> ProjectLifecycleLock<'a> {
    pub fn begin_transition(self) -> Result<ProjectLifecyclePermit<'a>, String> {
        let previous = self.lifecycle.sequence.fetch_add(1, Ordering::SeqCst);
        if previous % 2 != 0 {
            self.lifecycle.sequence.fetch_sub(1, Ordering::SeqCst);
            return Err("project lifecycle transition is already active".into());
        }
        Ok(ProjectLifecyclePermit {
            lifecycle: self.lifecycle,
            _guard: self.guard,
        })
    }
}

pub struct ProjectLifecyclePermit<'a> {
    lifecycle: &'a ProjectLifecycle,
    _guard: tokio::sync::MutexGuard<'a, ()>,
}

impl Drop for ProjectLifecyclePermit<'_> {
    fn drop(&mut self) {
        let previous = self.lifecycle.sequence.fetch_add(1, Ordering::SeqCst);
        debug_assert_eq!(previous % 2, 1, "project lifecycle sequence was not active");
    }
}

/// RFC3339 timestamp (matches the `created_at`/`modified_at` string convention).
fn now() -> String {
    chrono::Utc::now().to_rfc3339()
}

/// An empty project — the seed before a real project is loaded (storage.rs) or a
/// recording session populates segments.
pub fn empty_project() -> Project {
    let ts = now();
    Project {
        id: 0,
        workspace_id: "default".to_string(),
        name: "Untitled".to_string(),
        description: None,
        segments: Vec::new(),
        status: ProjectStatus::Draft,
        export_targets: Vec::new(),
        settings: ScopedSettings::default(),
        created_at: ts.clone(),
        modified_at: ts.clone(),
        last_opened_at: ts,
        recording_segment_id: None,
        recording_take_id: None,
        recording_insert_after: None,
        pending_press_started_ms: None,
        rewound: None,
        recording_run: 0,
    }
}

/// Drop the current recording take when it's still EMPTY (no footage) — used when a verb MOVES
/// the recording pointer elsewhere, so zero-length junk doesn't accumulate. Clears the pointer.
pub fn remove_empty_recording_take(project: &mut Project) {
    if let Some(tid) = project.recording_take_id {
        for seg in project.segments.iter_mut() {
            if let Some(i) = seg
                .takes
                .iter()
                .position(|t| t.id == tid && t.duration_ms == 0)
            {
                seg.takes.remove(i);
                project.recording_take_id = None;
                // The next Take gets this number, and it is not the one that Rewind began.
                if let Some(last) = project.rewound.as_mut().filter(|r| r.going_on == tid) {
                    last.going_on = crate::rewind::DELETED;
                }
                return;
            }
        }
    }
}

/// What was saved of the Take that just ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedTake {
    pub saved_ms: u64,
    pub last_group: u64,
}

/// Is this only the end of a mistake? A Discard of the running Take goes on in a new Take, and the first
/// group in that one is the group that was open at the press. If nothing else came, it is no Take of its
/// own. The times of the presses alone do not tell: New Take, and later a Discard of the Take before it,
/// leave the same ones.
pub fn is_end_of_a_discard(project: &Project, take: &Take) -> bool {
    let range = &take.buffer_range;
    let one_group = take.duration_ms > 0 && range.first_gop_index == range.last_gop_index;
    let press = take
        .press_started_ms
        .filter(|press| range.start_timestamp_ms <= *press);
    let mut takes = project.segments.iter().flat_map(|s| &s.takes);
    one_group
        && press.is_some()
        && takes.any(|t| {
            t.state == TakeState::Discarded && t.discarded_running && t.press_ended_ms == press
        })
}

/// The running Take is about to end, and is discarded as well if it is only the end of a mistake.
fn leave_out_the_rest(project: &mut Project, take_id: Option<u64>, now: &str) {
    let mut takes = project.segments.iter().flat_map(|s| &s.takes);
    let found = takes.find(|t| Some(t.id) == take_id);
    if !found.is_some_and(|t| t.state == TakeState::Active && is_end_of_a_discard(project, t)) {
        return;
    }
    let mut takes = project.segments.iter_mut().flat_map(|s| &mut s.takes);
    if let Some(take) = takes.find(|t| Some(t.id) == take_id) {
        take.state = TakeState::Discarded;
        take.modified_at = now.to_string();
    }
}

/// Recording is over: the Take keeps what it has, nothing grows any more, and the project is a
/// draft again. `keep_place` is for a stop nobody asked for. The next Take then lands where this one
/// was, not at the end of the project.
pub fn live_end_recording(
    project: &mut Project,
    ended_ms: Option<u64>,
    keep_place: bool,
    now: &str,
) -> Option<EndedTake> {
    let take_id = project.recording_take_id;
    let segment = project
        .segments
        .iter()
        .find(|s| s.takes.iter().any(|t| Some(t.id) == take_id))
        .map(|s| s.id)
        .or(project.recording_segment_id);
    // A placeholder without footage must not stay as a 00:00 row.
    let rewound = project.rewound.clone();
    remove_empty_recording_take(project);
    leave_out_the_rest(project, project.recording_take_id, now);
    let mut ended = None;
    // `rewound` stays until the next recording. A step of Undo from before can need it.
    crate::rewind::drop_empty_rest(project);
    // Right after Rewind, the newest footage is in the parts around the cut.
    let nothing_new = |last: &crate::types::Rewound| {
        take_id == Some(last.going_on) && project.recording_take_id.is_none()
    };
    if let Some(last) = rewound.filter(nothing_new) {
        let parts = [last.before, Some(last.rest)];
        let mut takes = project.segments.iter().flat_map(|s| &s.takes);
        let saved = parts.map(|id| takes.clone().find(|t| Some(t.id) == id));
        ended = saved.into_iter().flatten().next().map(|take| EndedTake {
            saved_ms: take.duration_ms,
            last_group: take.buffer_range.last_gop_index,
        });
        if project.recording_insert_after == Some(last.going_on) {
            let place = takes.rfind(|t| parts.contains(&Some(t.id)));
            project.recording_insert_after = place.map(|t| t.id);
        }
    }
    if let Some(take) = project
        .segments
        .iter_mut()
        .flat_map(|s| s.takes.iter_mut())
        .find(|t| Some(t.id) == project.recording_take_id)
    {
        if take.press_ended_ms.is_none() {
            take.press_ended_ms = ended_ms;
        }
        ended = Some(EndedTake {
            saved_ms: take.duration_ms,
            last_group: take.buffer_range.last_gop_index,
        });
    }
    project.recording_take_id = None;
    let elsewhere = project.recording_insert_after.is_some()
        || project.segments.last().map(|s| s.id) != segment;
    if keep_place && elsewhere {
        project.recording_segment_id = segment;
    } else {
        // An anchor of the last session must not redirect the next Start Recording.
        project.recording_segment_id = None;
        project.recording_insert_after = None;
    }
    project.pending_press_started_ms = None;
    project.status = ProjectStatus::Draft;
    project.modified_at = now.to_string();
    ended
}

/// Insert `take` into `seg` honoring the take-level anchor: right after `insert_after`
/// when that take lives in this segment, else append at the bottom. Returns true when a
/// positioned insert happened (caller then chains the anchor to the new take so consecutive
/// recordings stay in order).
pub(crate) fn insert_take_at_anchor(
    seg: &mut Segment,
    take: Take,
    insert_after: Option<u64>,
    now: &str,
) -> bool {
    if let Some(pos) = insert_after.and_then(|aid| seg.takes.iter().position(|t| t.id == aid)) {
        if pos + 1 < seg.takes.len() {
            seg.takes.insert(pos + 1, take);
            seg.modified_at = now.to_string();
            return true;
        }
    }
    project_ops::add_take(seg, take, now);
    insert_after.is_some() && seg.takes.len() >= 2 && {
        // anchored to the (former) last take → append IS the positioned insert; chain anyway
        let n = seg.takes.len();
        insert_after == seg.takes.get(n - 2).map(|t| t.id)
    }
}

fn find_seg(project: &mut Project, segment_id: u64) -> Option<&mut Segment> {
    project.segments.iter_mut().find(|s| s.id == segment_id)
}

// Live capture -> Project model
//
// The RTMP/GOP path (`main.rs` RtmpEvent handler) calls these so a live stream populates the
// same `Project` the UI renders, replacing the legacy `segment.rs` path. Each stream/start
// anchors a segment with an Active take at the bottom of the project, and incoming GOPs extend
// that take.

fn next_segment_id(p: &Project) -> u64 {
    p.segments.iter().map(|s| s.id).max().unwrap_or(0) + 1
}
fn next_order(p: &Project) -> u32 {
    p.segments.iter().map(|s| s.order).max().unwrap_or(0) + 1
}
pub(crate) fn next_take_id(p: &Project) -> u64 {
    p.segments
        .iter()
        .flat_map(|s| &s.takes)
        .map(|t| t.id)
        .max()
        .unwrap_or(0)
        + 1
}

/// Capture must remain usable when OS entropy is unavailable. A take created in that state is
/// deliberately left without transcript ownership and every transcript command fails closed until
/// a later startup/open normalization can mint and durably persist an identity.
fn best_effort_take_ownership_id() -> Option<TakeOwnershipId> {
    match TakeOwnershipId::mint() {
        Ok(identity) => Some(identity),
        Err(error) => {
            tracing::error!(
                target: "retakeforge::project",
                error = %error,
                "Created take without transcript ownership; transcription is unavailable for it"
            );
            None
        }
    }
}

/// THE recording invariant: the take currently being grown by live capture is always the
/// `Active` take of the LAST segment. Every verb (retry / +take / new-segment) and the GOP
/// handler maintain this, so they coordinate WITHOUT a separate shared pointer — whoever
/// changed the last-segment Active take wins, and the GOP handler follows it automatically.
/// This is why retry/+take now affect the live recording (they swap that Active take).

pub(crate) fn new_recording_take(id: u64, seg_id: u64, seq: u64, pts_ms: u64, now: &str) -> Take {
    Take {
        id,
        segment_id: seg_id,
        state: TakeState::Active,
        duration_ms: 0,
        buffer_range: BufferRange {
            first_gop_index: seq,
            last_gop_index: seq,
            start_timestamp_ms: pts_ms,
            end_timestamp_ms: pts_ms,
        },
        markers: vec![],
        notes: vec![],
        tags: vec![],
        moved_from: None,
        recorded_at: now.to_string(),
        modified_at: now.to_string(),
        // Stamped after creation by `live_ensure_recording_take` (consumes the
        // `pending_press_started_ms` one-shot latch); never set here.
        press_started_ms: None,
        press_ended_ms: None,
        discarded_running: false,
        media_source_id: None,
        media_generation: None,
        take_ownership_id: best_effort_take_ownership_id(),
    }
}

/// Begin recording (called by Start Recording). When creating a new segment, the first GOP adds
/// the recording take into it (`live_ensure_recording_take` fills it). Anchor-aware: if the user
/// explicitly anchored a segment beforehand (`recording_segment_id` set and valid), recording
/// starts there instead of creating a new segment so the Segment Explorer anchor indicator stays
/// accurate. Stale anchors cannot leak across sessions because StreamStopped clears the anchor.
pub fn live_start_segment(project: &mut Project, new_segment: bool, now: &str) {
    let anchored = project
        .recording_segment_id
        .filter(|id| project.segments.iter().any(|s| s.id == *id));
    if anchored.is_none() {
        // Default (`start_recording_new_segment = false`): append the recording take to the
        // existing last segment, because a segment is a sequence of takes and the explicit
        // New Segment verb starts a new section. Create a new segment only when the setting
        // asks for it or when there is no segment to append to yet.
        if new_segment || project.segments.is_empty() {
            let id = next_segment_id(project);
            let order = next_order(project);
            project.segments.push(Segment {
                id,
                label: None,
                takes: vec![],
                notes: vec![],
                tags: vec![],
                order,
                created_at: now.to_string(),
                modified_at: now.to_string(),
            });
        }
        project.recording_segment_id = None;
        project.recording_insert_after = None; // no take-level anchor on a fresh arm
    }
    // Either way the first GOP starts a fresh recording take (in the anchor segment if set,
    // else the new last segment — `live_ensure_recording_take`'s fallback order). A pre-arm
    // TAKE-level anchor (set_anchor_take) survives into the session: the first GOP inserts there.
    project.recording_take_id = None;
    project.rewound = None;
    static RUNS: AtomicU64 = AtomicU64::new(0);
    project.recording_run = RUNS.fetch_add(1, Ordering::SeqCst) + 1;
    project.status = ProjectStatus::Recording;
    project.modified_at = now.to_string();
}

/// Resume from a capture pause when splitting into a fresh take.
///
/// The take that was recording before the pause freezes (keeping its pre-pause GOPs as a kept
/// part) and a fresh take begins on the next GOP. Without resetting `recording_take_id`, the same
/// take would keep growing across the pause gap and span the whole session on the absolute OBS
/// stream clock.
///
/// `creates_segment` mirrors the `pause_creates_segment` setting: whether the fresh take lands in
/// a new segment or in the current/last segment.
pub fn live_resume(project: &mut Project, creates_segment: bool, now: &str) {
    // If the current recording take never received any footage (for example +Take while paused, or
    // a pause right after Start Recording before the first GOP), drop it so freezing does not leave
    // a 0:00 kept take with an empty frame. Same cleanup StreamStopped uses; a no-op when the take
    // has footage.
    remove_empty_recording_take(project);
    leave_out_the_rest(project, project.recording_take_id, now);
    // The frozen take stays as-is (a kept part); just stop pointing capture at it.
    project.recording_take_id = None;
    project.recording_insert_after = None;
    if creates_segment {
        let id = next_segment_id(project);
        let order = next_order(project);
        project.segments.push(Segment {
            id,
            label: None,
            takes: vec![],
            notes: vec![],
            tags: vec![],
            order,
            created_at: now.to_string(),
            modified_at: now.to_string(),
        });
        project.recording_segment_id = Some(id);
    } else {
        // Continue in the current segment: the fresh take appends to the last one.
        project.recording_segment_id = project.segments.last().map(|s| s.id);
    }
    project.status = ProjectStatus::Recording;
    project.modified_at = now.to_string();
}

/// Set the segment anchor ("new takes land here") without creating a take. While not recording
/// this records intent; Start Recording honors it (`live_start_segment`) and the first GOP creates
/// the take there (`live_ensure_recording_take`). While recording, use `live_record_into_segment`
/// instead (anchors and starts the fresh take immediately).
pub fn set_anchor_impl(project: &RwLock<Project>, segment_id: u64) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    if !p.segments.iter().any(|s| s.id == segment_id) {
        return Err("segment not found".into());
    }
    p.recording_segment_id = Some(segment_id);
    p.recording_insert_after = None; // segment-level anchor = append at that segment's bottom
    p.modified_at = now();
    Ok(p.clone())
}

/// Set the take-level pre-arm anchor: new takes will insert right after `take_id` in `segment_id`
/// ("record between these two takes"). Start Recording honors it and the first GOP creates the
/// take at that position. While recording, use `record_after_take_impl` instead.
pub fn set_anchor_take_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let ok = p
        .segments
        .iter()
        .any(|s| s.id == segment_id && s.takes.iter().any(|t| t.id == take_id));
    if !ok {
        return Err("take not found in segment".into());
    }
    p.recording_segment_id = Some(segment_id);
    p.recording_insert_after = Some(take_id);
    p.modified_at = now();
    Ok(p.clone())
}

/// Record after a take while actively recording: set the take-level anchor and start a fresh take
/// inserted at that position immediately. The previously recording take stays as filed (kept if it
/// had footage, dropped if still empty).
pub fn record_after_take_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    let ok = p
        .segments
        .iter()
        .any(|s| s.id == segment_id && s.takes.iter().any(|t| t.id == take_id));
    if !ok {
        return Err("take not found in segment".into());
    }
    remove_empty_recording_take(&mut p);
    p.recording_segment_id = Some(segment_id);
    p.recording_insert_after = Some(take_id);
    let new_id = next_take_id(&p);
    let ins = p.recording_insert_after;
    let seg = find_seg(&mut p, segment_id).ok_or("segment not found")?;
    let take = Take {
        id: new_id,
        segment_id,
        state: TakeState::Active,
        duration_ms: 0,
        buffer_range: BufferRange {
            first_gop_index: 0,
            last_gop_index: 0,
            start_timestamp_ms: 0,
            end_timestamp_ms: 0,
        },
        markers: vec![],
        notes: vec![],
        tags: vec![],
        moved_from: None,
        recorded_at: now.clone(),
        modified_at: now.clone(),
        // Stamped by `project_record_after_take`'s command wrapper (`stamp_press_boundary`) once
        // this returns; the take already exists by then, so no lazy latch is needed.
        press_started_ms: None,
        press_ended_ms: None,
        discarded_running: false,
        media_source_id: None,
        media_generation: None,
        take_ownership_id: best_effort_take_ownership_id(),
    };
    let chained = insert_take_at_anchor(seg, take, ins, &now);
    if chained {
        p.recording_insert_after = Some(new_id);
    }
    p.recording_take_id = Some(new_id);
    p.modified_at = now;
    Ok(p.clone())
}

/// "Record here": anchor live capture to `segment_id` and start a fresh take there. The new take
/// becomes the recording take (`recording_take_id`); the segment's prior takes stay kept (a
/// segment is a sequence of good parts). The next GOPs grow this new take — so you can record
/// from where you want in the segment browser, not just the bottom of the last segment.
pub fn live_record_into_segment(project: &mut Project, segment_id: u64, now: &str) {
    if !project.segments.iter().any(|s| s.id == segment_id) {
        return;
    }
    // moving the recording pointer away from a still-EMPTY take leaves meaningless junk — drop it
    remove_empty_recording_take(project);
    project.recording_segment_id = Some(segment_id);
    project.recording_insert_after = None; // segment-level ⌖ = append at the bottom
    let take_id = next_take_id(project);
    if let Some(seg) = project.segments.iter_mut().find(|s| s.id == segment_id) {
        let take = Take {
            id: take_id,
            segment_id,
            state: TakeState::Active,
            duration_ms: 0,
            buffer_range: BufferRange {
                first_gop_index: 0,
                last_gop_index: 0,
                start_timestamp_ms: 0,
                end_timestamp_ms: 0,
            },
            markers: vec![],
            notes: vec![],
            tags: vec![],
            moved_from: None,
            recorded_at: now.to_string(),
            modified_at: now.to_string(),
            // Stamped by `project_record_into_segment`'s command wrapper once this returns; the
            // take already exists by then, so no lazy latch is needed.
            press_started_ms: None,
            press_ended_ms: None,
            discarded_running: false,
            media_source_id: None,
            media_generation: None,
            take_ownership_id: best_effort_take_ownership_id(),
        };
        project_ops::add_take(seg, take, now); // keeps prior takes (no supersede)
    }
    project.recording_take_id = Some(take_id);
    project.modified_at = now.to_string();
}

/// Return the `(segment_id, take_id)` of the take live capture should grow, CREATING it if
/// needed: reuse the last segment's Active take; else add a take to the last segment (e.g. a
/// just-created New Segment); else (no segments) start a new segment + take. So after Retry /
/// +Take swap the last-segment Active take, the next GOP automatically grows the new one.
pub fn live_ensure_recording_take(
    project: &mut Project,
    seq: u64,
    pts_ms: u64,
    now: &str,
) -> (u64, u64) {
    // Grow the EXPLICIT recording take if it still exists. `recording_take_id` is the transient
    // "which take is growing" — separate from keep-status — so MANY kept takes can coexist and
    // +Take/Retry correctly steer capture to the NEW take (not "the first Active one").
    if let Some(tid) = project.recording_take_id {
        if let Some(seg) = project
            .segments
            .iter()
            .find(|s| s.takes.iter().any(|t| t.id == tid))
        {
            return (seg.id, tid);
        }
    }
    // No recording take → start one in the anchor segment (else last, else a new segment).
    let take_id = next_take_id(project);
    let target = project
        .recording_segment_id
        .filter(|id| project.segments.iter().any(|s| s.id == *id))
        .or_else(|| project.segments.last().map(|s| s.id));
    let sid = match target {
        Some(sid) => {
            // Honor the take-level anchor: the fresh take inserts after it, and the anchor chains
            // to the new take so consecutive recordings stay in order.
            let ins = project.recording_insert_after;
            let seg = project.segments.iter_mut().find(|s| s.id == sid).unwrap();
            let chained = insert_take_at_anchor(
                seg,
                new_recording_take(take_id, sid, seq, pts_ms, now),
                ins,
                now,
            );
            if chained {
                project.recording_insert_after = Some(take_id);
            } else if ins.is_some() {
                project.recording_insert_after = None; // stale/foreign anchor → plain append
            }
            sid
        }
        None => {
            let sid = next_segment_id(project);
            let order = next_order(project);
            project.segments.push(Segment {
                id: sid,
                label: None,
                takes: vec![new_recording_take(take_id, sid, seq, pts_ms, now)],
                notes: vec![],
                tags: vec![],
                order,
                created_at: now.to_string(),
                modified_at: now.to_string(),
            });
            sid
        }
    };
    project.recording_take_id = Some(take_id);
    project.status = ProjectStatus::Recording;
    project.modified_at = now.to_string();
    // Consume the one-shot pending-press latch: Start Recording and New Segment could not stamp
    // `press_started_ms` immediately because the take did not exist yet, so they armed this latch
    // instead. Stamp it now that the take is real. Only reached on the fresh-take path above (the
    // early-return reuse branch never gets here), so an already-growing take is never re-stamped
    // from a later, unrelated verb's latch.
    if let Some(press_ms) = project.pending_press_started_ms.take() {
        if let Some(seg) = project.segments.iter_mut().find(|s| s.id == sid) {
            if let Some(t) = seg.takes.iter_mut().find(|t| t.id == take_id) {
                if t.press_started_ms.is_none() {
                    t.press_started_ms = Some(press_ms);
                }
            }
        }
    }
    (sid, take_id)
}

// Stream-discontinuity auto-split thresholds. When an incoming GOP's pts shows the stream
// restarted (OBS drop/reconnect, a long encoder/scene stall, or a backward pts jump), the current
// take is frozen and a fresh one started so no take spans a discontinuity and every take stays a
// contiguous, seekable run.
//
// What counts is the time in which nothing was recorded: from the end of the group before to the start of
// this one. The distance between two starts says less, because a long group before a short one looks like
// a gap. That is how every recording with long keyframe intervals ends.
const SPLIT_GAP_MS: u64 = 3000;

/// Extend the active recording take as a GOP arrives: grow its buffer range + duration.
/// Anchors the start on the FIRST GOP of a verb-created take (placeholder range, start==0),
/// so a Retry/+Take/New-Segment take created before any GOP gets the correct start time.
///
/// Duration = the SUM of each GOP's OWN length (`gop_duration_ms`, 1000ms for a 1s keyframe
/// interval). `GopBuilder` measures it up to the next keyframe and leaves out a break or a pause
/// between GOPs, so it matches what the player computes from
/// `get_gop_durations` and is immune to OBS's absolute-pts jumps (no clamp, no slow-drift
/// re-inflation). The discontinuity itself is handled by `live_apply_gop`'s auto-split, which
/// guarantees a take never spans one. `end_timestamp_ms` keeps the TRUE absolute pts (for split
/// detection + per-GOP media-timeline override math).
///
/// Media identity: the first GOP binds `media_source_id` to the identity the committed
/// GOP itself was stamped with (never whichever ring/spool happens to be active when the event is
/// dequeued) and starts `media_generation` at 1. Every later GOP must carry the same source id;
/// a mismatch leaves the take untouched and returns a typed error so the caller can fail closed
/// (assignment disarm), because one take is by definition footage from one source session and
/// capture semantics forbid a source-triggered split. Each successful growth bumps
/// `media_generation` (monotonic revision on ownership growth), which extraction callers must
/// present to prove they saw the current ownership state.
pub fn live_extend_take(
    project: &mut Project,
    seg_id: u64,
    take_id: u64,
    seq: u64,
    pts_ms: u64,
    gop_duration_ms: u64,
    source_id: crate::buffer::SourceId,
    now: &str,
) -> Result<(), TakeMediaBindError> {
    let source_hex = source_id.to_hex();
    if let Some(seg) = project.segments.iter_mut().find(|s| s.id == seg_id) {
        if let Some(t) = seg.takes.iter_mut().find(|t| t.id == take_id) {
            let placeholder = t.buffer_range.start_timestamp_ms == 0 && t.duration_ms == 0;
            match &t.media_source_id {
                Some(bound) if *bound != source_hex => {
                    return Err(TakeMediaBindError::SourceMismatch {
                        take_id,
                        seq,
                        bound: bound.clone(),
                        incoming: source_hex,
                    });
                }
                // A take that already holds footage but has no proven source (legacy, or restored
                // from an older JSON) must never be extended with new media: its old range would
                // silently be claimed by the new source. A fresh take (no footage yet, whether a
                // verb placeholder or one just created by `live_ensure_recording_take`) binds below.
                None if t.duration_ms > 0 => {
                    return Err(TakeMediaBindError::UnprovenExistingFootage { take_id, seq });
                }
                _ => {}
            }
            if placeholder {
                // First GOP of a placeholder take — anchor its start here.
                t.buffer_range.first_gop_index = seq;
                t.buffer_range.start_timestamp_ms = pts_ms;
            }
            if t.media_source_id.is_none() {
                // First committed GOP of this take: bind its identity from the GOP's own stamp.
                t.media_source_id = Some(source_hex);
            }
            t.duration_ms = t.duration_ms.saturating_add(gop_duration_ms);
            t.buffer_range.last_gop_index = seq;
            t.buffer_range.end_timestamp_ms = pts_ms;
            t.media_generation = Some(t.media_generation.unwrap_or(0).saturating_add(1));
            t.modified_at = now.to_string();
            project.modified_at = now.to_string();
        }
    }
    Ok(())
}

/// Typed refusal from `live_extend_take`: the Project is left untouched when returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakeMediaBindError {
    /// The recording take is bound to one source session and a GOP from another arrived.
    SourceMismatch {
        take_id: u64,
        seq: u64,
        bound: String,
        incoming: String,
    },
    /// The recording take already holds footage with no persisted source proof.
    UnprovenExistingFootage { take_id: u64, seq: u64 },
}

impl std::fmt::Display for TakeMediaBindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SourceMismatch {
                take_id,
                seq,
                bound,
                incoming,
            } => write!(
                f,
                "take {take_id} is bound to media source {bound} but GOP seq {seq} was committed under {incoming}"
            ),
            Self::UnprovenExistingFootage { take_id, seq } => write!(
                f,
                "take {take_id} already holds footage without a proven media source; refusing to append GOP seq {seq}"
            ),
        }
    }
}

impl std::error::Error for TakeMediaBindError {}

/// If the incoming GOP (`seq`, `pts_ms`) should FREEZE the current recording take and start a fresh one
/// (a stream discontinuity), return `Some((delta_ms, seq_gap))` for logging; else `None`. `last_end_ms`
/// is where the last group of that take ended. Pure read: the caller performs the split. Never splits a
/// take with no real footage yet (the first GOP, a just-resumed empty take, or a verb-created
/// placeholder), so a manual pause/resume jump and the very first frame can't trigger a spurious split.
fn live_split_reason(
    project: &Project,
    seq: u64,
    pts_ms: u64,
    last_end_ms: Option<u64>,
) -> Option<(i64, u64)> {
    let tid = project.recording_take_id?;
    let t = project
        .segments
        .iter()
        .flat_map(|s| &s.takes)
        .find(|t| t.id == tid)?;
    if t.duration_ms == 0 {
        return None;
    }
    let delta = pts_ms as i64 - t.buffer_range.end_timestamp_ms as i64;
    let seq_gap = seq.saturating_sub(t.buffer_range.last_gop_index);
    // Backward / zero / wrap: pts is monotonic in normal operation, so a non-advancing pts is an
    // unambiguous discontinuity (a reconnect often resets the clock LOWER, which a `delta > N` test
    // on a positive number would miss). Hardcoded, not tunable.
    if delta <= 0 {
        return Some((delta, seq_gap));
    }
    let last_end_ms = last_end_ms.unwrap_or(t.buffer_range.end_timestamp_ms);
    if pts_ms.saturating_sub(last_end_ms) > SPLIT_GAP_MS {
        Some((delta, seq_gap))
    } else {
        None
    }
}

/// Apply ONE live GOP to the project — the whole per-GOP decision the RTMP handler makes,
/// extracted so it's unit-testable (incl. pause + auto-split). Returns `true` if the project
/// changed. `paused` = pause ASSIGNMENT: keep ingesting/buffering, but don't grow takes while
/// paused. `gop_duration_ms` = this GOP's own length (real footage it contributes), `last_end_ms` =
/// where the last group of the recording take ended (`SavedGroups::end_of_running`).
/// `source_id` = the identity stamped on the committed GOP (see `live_extend_take`); an identity
/// mismatch is returned as `Err` with the Project untouched, never turned into a split.
pub fn live_apply_gop(
    project: &mut Project,
    paused: bool,
    seq: u64,
    pts_ms: u64,
    gop_duration_ms: u64,
    last_end_ms: Option<u64>,
    resume_continue: bool,
    source_id: crate::buffer::SourceId,
    now: &str,
) -> Result<bool, TakeMediaBindError> {
    if paused {
        return Ok(false);
    }
    // The group that was open when Rewind was pressed belongs to the part that was left out.
    if let Some(last) = &project.rewound {
        if last.claims(seq, pts_ms) {
            let rest = last.rest;
            let segment = project
                .segments
                .iter()
                .find(|s| s.takes.iter().any(|t| t.id == rest))
                .map(|s| s.id);
            // The person has deleted that part. The end of it is not worth a new row.
            let Some(sid) = segment else {
                return Ok(false);
            };
            live_extend_take(
                project,
                sid,
                rest,
                seq,
                pts_ms,
                gop_duration_ms,
                source_id,
                now,
            )?;
            return Ok(true);
        }
        crate::rewind::drop_empty_rest(project);
    }
    // Discontinuity auto-split: freeze the current take and start a fresh one before growing,
    // unless this is the first GOP after a pause-to-resume in continue mode (`resume_continue`). A
    // pause is an intentional gap, so its resume PTS jump must not split the take. Paused footage
    // never got a seq (`server.rs` only feeds the GOP builder when not paused), so seqs stay
    // contiguous and the take stays one contiguous range. An unexpected stream drop has
    // `resume_continue == false` and still splits.
    if !resume_continue {
        if let Some((delta, seq_gap)) = live_split_reason(project, seq, pts_ms, last_end_ms) {
            // Preserve the segment the frozen take was recording into — `live_resume(false)` would
            // otherwise default the fresh take to the LAST segment, which is wrong when capture was
            // anchored into an EARLIER segment (record-into-segment). Same-segment by default.
            let cur_seg = project
                .recording_take_id
                .and_then(|tid| {
                    project
                        .segments
                        .iter()
                        .find(|s| s.takes.iter().any(|t| t.id == tid))
                })
                .map(|s| s.id);
            tracing::warn!(
                target: "retakeforge::buffer",
                "auto-split: stream discontinuity (Δpts={}ms, seq_gap={}) at seq {} — freezing take {:?}, starting fresh",
                delta, seq_gap, seq, project.recording_take_id
            );
            live_resume(project, false, now);
            if let Some(sid) = cur_seg {
                project.recording_segment_id = Some(sid);
            }
        }
    }
    let (sid, tid) = live_ensure_recording_take(project, seq, pts_ms, now);
    // `live_ensure_recording_take` only creates a NEW placeholder (which binds cleanly below) when
    // no recording take exists; the identity refusals inside `live_extend_take` therefore only
    // fire against an already-existing take, leaving the Project exactly as it was.
    live_extend_take(
        project,
        sid,
        tid,
        seq,
        pts_ms,
        gop_duration_ms,
        source_id,
        now,
    )?;
    Ok(true)
}

/// Execute Project mutation only after the assigned GOP has a successful spool commit. A failure
/// disarms assignment and leaves the Project untouched while ring ingest continues independently.
pub fn after_durable_gop_commit<T, E>(
    assignment_started: &std::sync::atomic::AtomicBool,
    recording_integrity_error: &std::sync::atomic::AtomicBool,
    armed: bool,
    paused: bool,
    spool_commit: Result<(), E>,
    apply: impl FnOnce() -> T,
) -> Result<T, E> {
    if armed && !paused {
        if let Err(error) = spool_commit {
            assignment_started.store(false, std::sync::atomic::Ordering::SeqCst);
            recording_integrity_error.store(true, std::sync::atomic::Ordering::SeqCst);
            return Err(error);
        }
    }
    Ok(apply())
}

// ── demo seed (≈ the TS demoProject) ──────────────────────────────────────────

fn d_marker(
    id: u64,
    take_id: u64,
    pos_ms: u64,
    mt: MarkerType,
    label: &str,
    promote: bool,
) -> Marker {
    Marker {
        id,
        take_id,
        position_ms: pos_ms,
        marker_type: mt,
        label: label.into(),
        behavior: promote.then_some(MarkerBehavior::PromoteToChapter),
        color: None,
        created_at: now(),
        modified_at: now(),
    }
}

fn d_take(id: u64, seg: u64, state: TakeState, dur_sec: u64, markers: Vec<Marker>) -> Take {
    Take {
        id,
        segment_id: seg,
        state,
        duration_ms: dur_sec * 1000,
        buffer_range: BufferRange {
            first_gop_index: 0,
            last_gop_index: 0,
            start_timestamp_ms: 0,
            end_timestamp_ms: dur_sec * 1000,
        },
        markers,
        notes: vec![],
        tags: vec![],
        moved_from: None,
        recorded_at: now(),
        modified_at: now(),
        press_started_ms: None,
        press_ended_ms: None,
        discarded_running: false,
        media_source_id: None,
        media_generation: None,
        take_ownership_id: best_effort_take_ownership_id(),
    }
}

fn d_seg(id: u64, label: &str, order: u32, tags: &[&str], takes: Vec<Take>) -> Segment {
    Segment {
        id,
        label: Some(label.into()),
        takes,
        notes: vec![],
        tags: tags.iter().map(|s| (*s).to_string()).collect(),
        order,
        created_at: now(),
        modified_at: now(),
    }
}

/// A demo `Project` matching the TS `demoProject` for the `?data=live` smoke test. Contains 7
/// segments, one Active take each, and two promote-to-chapter markers (9 chapters). Keep in sync
/// with `src/demo/sampleProject.ts`.
pub fn seed_demo_project() -> Project {
    use MarkerType::{Flag, Star};
    use TakeState::*;
    let mut p = empty_project();
    p.name = "Launch video".into();
    p.status = ProjectStatus::Recording;
    p.segments = vec![
        d_seg(
            1,
            "Intro",
            1,
            &["intro"],
            vec![
                d_take(
                    1,
                    1,
                    Superseded,
                    32,
                    vec![d_marker(101, 1, 12_000, Flag, "wave", false)],
                ),
                d_take(
                    2,
                    1,
                    Active,
                    47,
                    vec![
                        d_marker(102, 2, 8_000, Flag, "hi", false),
                        d_marker(103, 2, 30_000, Star, "great line", true),
                    ],
                ),
                d_take(3, 1, Discarded, 8, vec![]),
            ],
        ),
        d_seg(
            2,
            "Problem hook",
            2,
            &["hook", "improv"],
            vec![
                d_take(4, 2, Superseded, 62, vec![]),
                d_take(
                    5,
                    2,
                    Alternative,
                    58,
                    vec![d_marker(104, 5, 30_000, Star, "punchy", false)],
                ),
                d_take(
                    6,
                    2,
                    Active,
                    70,
                    vec![d_marker(105, 6, 40_000, Flag, "stat", false)],
                ),
            ],
        ),
        d_seg(
            3,
            "Demo walkthrough",
            3,
            &["demo"],
            vec![
                d_take(
                    7,
                    3,
                    Active,
                    160,
                    vec![
                        d_marker(106, 7, 75_000, Flag, "step 2", false),
                        d_marker(107, 7, 122_000, Star, "the reveal", true),
                    ],
                ),
                d_take(8, 3, Abandoned, 12, vec![]),
            ],
        ),
        d_seg(
            4,
            "Pricing",
            4,
            &["pricing"],
            vec![
                d_take(9, 4, Superseded, 70, vec![]),
                d_take(12, 4, Superseded, 64, vec![]),
                d_take(
                    10,
                    4,
                    Active,
                    65,
                    vec![d_marker(108, 10, 23_000, Flag, "tiers", false)],
                ),
                d_take(13, 4, Alternative, 60, vec![]),
            ],
        ),
        d_seg(
            5,
            "Q&A",
            5,
            &[],
            vec![
                d_take(14, 5, Superseded, 168, vec![]),
                d_take(15, 5, Alternative, 122, vec![]),
                d_take(
                    16,
                    5,
                    Active,
                    192,
                    vec![
                        d_marker(109, 16, 60_000, Flag, "good question", false),
                        d_marker(110, 16, 140_000, Star, "great answer", false),
                    ],
                ),
            ],
        ),
        d_seg(
            6,
            "Wrap-up",
            6,
            &[],
            vec![
                d_take(17, 6, Abandoned, 6, vec![]),
                d_take(18, 6, Active, 32, vec![]),
            ],
        ),
        d_seg(
            7,
            "Outro / CTA",
            7,
            &["cta"],
            vec![d_take(11, 7, Active, 28, vec![])],
        ),
    ];
    p
}

// ── pure impls (no Tauri State; the exact logic the commands run) ─────────────

pub fn get_impl(project: &RwLock<Project>) -> Result<Project, String> {
    Ok(project.read().map_err(|e| e.to_string())?.clone())
}

pub fn set_take_state_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
    state: TakeState,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    let running = p.recording_take_id == Some(take_id);
    {
        let seg = find_seg(&mut p, segment_id).ok_or("segment not found")?;
        project_ops::set_take_state(seg, take_id, state, &now).map_err(|e| format!("{e:?}"))?;
        if running && state == TakeState::Discarded {
            let take = seg.takes.iter_mut().find(|t| t.id == take_id);
            take.ok_or("take not found")?.discarded_running = true;
        }
    }
    // If the take that's RECORDING was just given a non-recording keep-status (e.g. Discard the take
    // you're recording), stop recording into it — clear the pointer so the next GOP starts a FRESH
    // take. Marking it Good (Active) keeps recording (it's good-so-far).
    // It goes into the same Segment, which can have been moved away from the end.
    if running && state != TakeState::Active {
        p.recording_take_id = None;
        p.recording_segment_id = Some(segment_id);
    }
    p.modified_at = now;
    Ok(p.clone())
}

/// Move a segment by `delta` positions (−1 up / +1 down), renumbering `order` to
/// match the new array order. No-op at the ends. Mirrors projectStore `moveSegment`.
pub fn move_segment_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    delta: i32,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let i = p
        .segments
        .iter()
        .position(|s| s.id == segment_id)
        .ok_or("segment not found")?;
    let j = i as i32 + delta;
    if j < 0 || j as usize >= p.segments.len() {
        return Ok(p.clone()); // at an end — no-op
    }
    p.segments.swap(i, j as usize);
    let now = now();
    for (k, s) in p.segments.iter_mut().enumerate() {
        s.order = (k as u32) + 1;
    }
    p.modified_at = now;
    Ok(p.clone())
}

/// Drag-to-move: place a segment at an explicit index (drop position), clamped.
pub fn move_segment_to_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    to_index: usize,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let i = p
        .segments
        .iter()
        .position(|s| s.id == segment_id)
        .ok_or("segment not found")?;
    let to = to_index.min(p.segments.len() - 1);
    if to != i {
        let seg = p.segments.remove(i);
        p.segments.insert(to, seg);
        for (k, s) in p.segments.iter_mut().enumerate() {
            s.order = (k as u32) + 1;
        }
        p.modified_at = now();
    }
    Ok(p.clone())
}

/// Move a take to an explicit position, within its segment or across segments. Safe by
/// construction: a take is buffer-range pointers plus keep-status, with no take-to-take links, so
/// moving it just re-sequences. The recording take cannot move while capture is anchored to it.
pub fn move_take_to_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
    to_segment_id: u64,
    to_index: usize,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    if p.recording_take_id == Some(take_id) {
        return Err("the take being recorded can't be moved".into());
    }
    let from = p
        .segments
        .iter()
        .position(|s| s.id == segment_id)
        .ok_or("segment not found")?;
    let ti = p.segments[from]
        .takes
        .iter()
        .position(|t| t.id == take_id)
        .ok_or("take not found")?;
    let dest = p
        .segments
        .iter()
        .position(|s| s.id == to_segment_id)
        .ok_or("destination segment not found")?;
    let mut take = p.segments[from].takes.remove(ti);
    take.segment_id = to_segment_id;
    let cap = p.segments[dest].takes.len();
    p.segments[dest].takes.insert(to_index.min(cap), take);
    p.modified_at = now();
    Ok(p.clone())
}

/// Delete a take by removing it from its segment entirely. Unlike `Discard` (which only sets
/// keep-status to Discarded and keeps the take dimmed in the list), this drops the take from the
/// project. Non-destructive at the footage layer: a take is buffer-range pointers plus keep-status
/// with no take-to-take links, so removing it only drops the pointers while spool GOPs remain
/// untouched (and the undo snapshot makes this op undoable). The recording take cannot be deleted
/// while it is still growing; stop recording or Discard it first.
pub fn delete_take_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    if p.recording_take_id == Some(take_id) {
        return Err("the take being recorded can't be deleted — stop recording first".into());
    }
    let si = p
        .segments
        .iter()
        .position(|s| s.id == segment_id)
        .ok_or("segment not found")?;
    let ti = p.segments[si]
        .takes
        .iter()
        .position(|t| t.id == take_id)
        .ok_or("take not found")?;
    p.segments[si].takes.remove(ti);
    p.segments[si].modified_at = now();
    // A stale take-level anchor that pointed at the deleted take must not redirect the next
    // recording into a take that no longer exists.
    if p.recording_insert_after == Some(take_id) {
        p.recording_insert_after = None;
    }
    // The next Take can get this number while the last group of the rest is still on its way.
    if let Some(last) = &mut p.rewound {
        if last.rest == take_id {
            last.rest = crate::rewind::DELETED;
        }
        if last.going_on == take_id {
            last.going_on = crate::rewind::DELETED;
        }
        last.before = last.before.filter(|before| *before != take_id);
    }
    p.modified_at = now();
    Ok(p.clone())
}

/// Delete a segment by removing it from the project, allowed only while it holds zero takes. With
/// no takes there are no footage pointers to lose, so no cascade question arises; deleting a
/// segment that holds takes is refused. Refuses the segment anchored for recording (the next GOP
/// would land there); otherwise a stale non-recording anchor pointing at the deleted segment is
/// cleared so it cannot redirect a later recording into a missing segment. Other segments' ids and
/// orders remain untouched (no renumbering).
pub fn delete_segment_impl(project: &RwLock<Project>, segment_id: u64) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let si = p
        .segments
        .iter()
        .position(|s| s.id == segment_id)
        .ok_or("segment not found")?;
    if !p.segments[si].takes.is_empty() {
        return Err("only a segment with no takes can be deleted".into());
    }
    if p.status == ProjectStatus::Recording && p.recording_segment_id == Some(segment_id) {
        return Err("this segment is anchored for recording, anchor another segment or stop recording first".into());
    }
    p.segments.remove(si);
    if p.recording_segment_id == Some(segment_id) {
        p.recording_segment_id = None;
    }
    p.modified_at = now();
    Ok(p.clone())
}

/// Persist a segment's custom label (empty/whitespace clears it back to the order-derived name).
pub fn rename_segment_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    label: &str,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let s = p
        .segments
        .iter_mut()
        .find(|s| s.id == segment_id)
        .ok_or("segment not found")?;
    let trimmed = label.trim();
    s.label = if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    };
    p.modified_at = now();
    Ok(p.clone())
}

/// Append a new empty, unlabeled segment at the end of the project.
pub fn create_segment_impl(project: &RwLock<Project>) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    // A Take that got no group, for example right after Rewind, must not stay behind.
    remove_empty_recording_take(&mut p);
    let id = p.segments.iter().map(|s| s.id).max().unwrap_or(0) + 1;
    let order = p.segments.iter().map(|s| s.order).max().unwrap_or(0) + 1;
    p.segments.push(Segment {
        id,
        label: None,
        takes: vec![],
        notes: vec![],
        tags: vec![],
        order,
        created_at: now.clone(),
        modified_at: now.clone(),
    });
    // New Segment moves recording INTO the new segment: anchor there and clear the prior
    // recording take so the next GOP starts a fresh recording take in this segment.
    p.recording_segment_id = Some(id);
    p.recording_take_id = None;
    p.recording_insert_after = None; // a new segment records at its own bottom
    p.modified_at = now;
    Ok(p.clone())
}

/// Shared: start a fresh recording take on `segment_id` and make it THE recording take
/// (`recording_take_id`). `demote_prior` decides what happens to the take that WAS recording:
/// Retry → Alternative (keep as a backup), +Take → None (the prior stays a kept part). Placeholders fill in as GOPs arrive.
fn start_new_take_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    demote_prior: Option<TakeState>,
) -> Result<Project, String> {
    start_new_take_impl_with_ownership(project, segment_id, demote_prior, || {
        best_effort_take_ownership_id()
    })
}

fn start_new_take_impl_with_ownership<F>(
    project: &RwLock<Project>,
    segment_id: u64,
    demote_prior: Option<TakeState>,
    allocate_ownership: F,
) -> Result<Project, String>
where
    F: FnOnce() -> Option<TakeOwnershipId>,
{
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    // Idempotent on an empty recording take: rapid +Take/Retry clicks (or clicks before the
    // first GOP of the fresh take lands) must not stack zero-length takes. If the take we are
    // recording in this segment is still empty, there is nothing to split or scrap, so keep it.
    if let Some(tid) = p.recording_take_id {
        let empty_here = p.segments.iter().any(|s| {
            s.id == segment_id && s.takes.iter().any(|t| t.id == tid && t.duration_ms == 0)
        });
        if empty_here {
            return Ok(p.clone());
        }
    }
    if let (Some(state), Some(tid)) = (demote_prior, p.recording_take_id) {
        for seg in p.segments.iter_mut() {
            if let Some(t) = seg.takes.iter_mut().find(|t| t.id == tid) {
                t.state = state;
                t.modified_at = now.clone();
            }
        }
    }
    let take_id = p
        .segments
        .iter()
        .flat_map(|s| &s.takes)
        .map(|t| t.id)
        .max()
        .unwrap_or(0)
        + 1;
    let ins = p.recording_insert_after;
    let seg = find_seg(&mut p, segment_id).ok_or("segment not found")?;
    let take = Take {
        id: take_id,
        segment_id,
        state: TakeState::Active,
        duration_ms: 0,
        buffer_range: BufferRange {
            first_gop_index: 0,
            last_gop_index: 0,
            start_timestamp_ms: 0,
            end_timestamp_ms: 0,
        },
        markers: vec![],
        notes: vec![],
        tags: vec![],
        moved_from: None,
        recorded_at: now.clone(),
        modified_at: now.clone(),
        // Stamped by `project_retry`/`project_new_take`'s command wrapper once this returns; the
        // take already exists by then, so no lazy latch is needed.
        press_started_ms: None,
        press_ended_ms: None,
        discarded_running: false,
        media_source_id: None,
        media_generation: None,
        take_ownership_id: allocate_ownership(),
    };
    // Honor and chain the take-level anchor.
    let chained = insert_take_at_anchor(seg, take, ins, &now);
    if chained {
        p.recording_insert_after = Some(take_id);
    } else if ins.is_some() {
        p.recording_insert_after = None;
    }
    p.recording_take_id = Some(take_id);
    p.modified_at = now;
    Ok(p.clone())
}

/// Retry: redo this take — the take that was recording becomes an Alternative (kept backup), then
/// a fresh recording take starts.
pub fn retry_impl(project: &RwLock<Project>, segment_id: u64) -> Result<Project, String> {
    start_new_take_impl(project, segment_id, Some(TakeState::Alternative))
}

/// +Take: a new PART — the prior take stays kept (Active); just start a fresh recording take.
pub fn new_take_impl(project: &RwLock<Project>, segment_id: u64) -> Result<Project, String> {
    start_new_take_impl(project, segment_id, None)
}

pub fn next_marker_id(p: &Project) -> u64 {
    p.segments
        .iter()
        .flat_map(|s| &s.takes)
        .flat_map(|t| &t.markers)
        .map(|m| m.id)
        .max()
        .unwrap_or(100)
        + 1
}

/// Drop a marker on a take (default `Flag`). Optional behavior is written in the same
/// locked mutation, so Chapter creation never guesses a just-created marker id.
pub fn add_marker_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
    position_ms: u64,
    label: String,
    behavior: Option<MarkerBehavior>,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    let marker_id = next_marker_id(&p);
    let seg = find_seg(&mut p, segment_id).ok_or("segment not found")?;
    let take = seg
        .takes
        .iter_mut()
        .find(|t| t.id == take_id)
        .ok_or("take not found")?;
    // The player can stand a little behind this: the sound of a Take is some milliseconds longer. A mark
    // behind the end would be in no part of the video.
    let position_ms = position_ms.min(take.duration_ms);
    take.markers.push(Marker {
        id: marker_id,
        take_id,
        position_ms,
        marker_type: MarkerType::Flag,
        label,
        behavior,
        color: None,
        created_at: now.clone(),
        modified_at: now.clone(),
    });
    take.modified_at = now.clone();
    p.modified_at = now;
    Ok(p.clone())
}

pub fn toggle_promote_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
    marker_id: u64,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    let seg = find_seg(&mut p, segment_id).ok_or("segment not found")?;
    let marker = seg
        .takes
        .iter_mut()
        .find(|t| t.id == take_id)
        .ok_or("take not found")?
        .markers
        .iter_mut()
        .find(|m| m.id == marker_id)
        .ok_or("marker not found")?;
    marker.behavior = match marker.behavior {
        Some(MarkerBehavior::PromoteToChapter) => None,
        _ => Some(MarkerBehavior::PromoteToChapter),
    };
    p.modified_at = now;
    Ok(p.clone())
}

/// Set a marker's label (mirrors `setMarkerLabel`; Export-Prep chapter editing writes the
/// promoted marker's label). Was optimistic-only in the store — a live backend push reverted
/// the edit until this existed.
pub fn set_marker_label_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
    marker_id: u64,
    label: &str,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    let seg = find_seg(&mut p, segment_id).ok_or("segment not found")?;
    let marker = seg
        .takes
        .iter_mut()
        .find(|t| t.id == take_id)
        .ok_or("take not found")?
        .markers
        .iter_mut()
        .find(|m| m.id == marker_id)
        .ok_or("marker not found")?;
    marker.label = label.trim().to_string();
    p.modified_at = now;
    Ok(p.clone())
}

/// Set the note of a Take. An empty text removes it. Returns `None` if nothing changes.
pub fn set_take_note_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
    text: &str,
) -> Result<Option<Project>, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    let text = text.trim();
    let takes = p.segments.iter().flat_map(|s| &s.takes);
    let id = takes.flat_map(|t| &t.notes).map(|n| n.id).max();
    let reference = TakeRef {
        project: p.id,
        segment: segment_id,
        take: take_id,
    };
    let seg = find_seg(&mut p, segment_id).ok_or("segment not found")?;
    let take = seg.takes.iter_mut().find(|t| t.id == take_id);
    let take = take.ok_or("take not found")?;
    if take.notes.first().map_or("", |note| note.body.as_str()) == text {
        return Ok(None);
    }
    if text.is_empty() {
        take.notes.remove(0);
    } else if let Some(note) = take.notes.first_mut() {
        note.body = text.to_string();
        note.modified_at = now.clone();
    } else {
        take.notes.push(Note {
            id: id.unwrap_or(0) + 1,
            target: NoteTarget::Take { reference },
            body: text.to_string(),
            include_in_output: false,
            created_at: now.clone(),
            modified_at: now.clone(),
        });
    }
    take.modified_at = now.clone();
    p.modified_at = now;
    Ok(Some(p.clone()))
}

/// Unified marker execution: dispatch a canonical `types::MarkerBehavior` against the Project
/// model by routing to the same pure `_impl` mutations every other verb already uses, letting
/// markers, action-bar buttons, and take-states share one execution path.
///
/// `segment_id`/`take_id` are the segment/take the firing marker lives on (every variant that
/// needs a target uses these — `RetryTake`/`NewTake`/`CreateSegment` only need `segment_id`,
/// `SetTakeState` needs both, `LabelSegment` only needs `segment_id`). `marker_id` is the firing
/// marker's own id, needed only by `PromoteToChapter` (see its doc comment on `MarkerBehavior`).
///
/// `PromoteToChapter` (without a `marker_id`) and `NoteAnchor` are documented no-ops today (the
/// Project model has nowhere else for them to land yet) — they still return the CURRENT project
/// unchanged via `get_impl`, so the command wrapper's before/after diff sees no mutation and
/// `stamp_press_boundary` correctly stamps nothing.
pub fn execute_marker_behavior_impl(
    project: &RwLock<Project>,
    segment_id: u64,
    take_id: u64,
    marker_id: Option<u64>,
    behavior: &MarkerBehavior,
) -> Result<Project, String> {
    match behavior {
        MarkerBehavior::None => get_impl(project),
        // rewind_to_marker is reserved for a future precision-retry; retry_impl has no sub-take
        // rewind target yet, so it's accepted but ignored (see the field's doc comment).
        MarkerBehavior::RetryTake {
            rewind_to_marker: _,
        } => retry_impl(project, segment_id),
        MarkerBehavior::NewTake => new_take_impl(project, segment_id),
        MarkerBehavior::CreateSegment { insert_at } => {
            // Two sequential lock acquisitions (create, then reposition from the returned
            // snapshot), not one critical section. Safe under single-user, sequentially-awaited
            // IPC; if a concurrent mutation path is added later, fold this into one locked impl.
            let created = create_segment_impl(project)?;
            let new_id = created.segments.last().map(|s| s.id);
            let from_index = created.segments.iter().position(|s| s.id == segment_id);
            match (new_id, from_index) {
                // Only reposition when the new segment landed somewhere other than where it
                // already is (append is a no-op for `After` on an empty/first project) and the
                // origin segment is a REAL segment in this project — a sentinel/absent
                // `segment_id` (e.g. no segment focused yet) just leaves the default append.
                (Some(new_id), Some(from_index)) if new_id != segment_id => {
                    let to_index = match insert_at {
                        InsertAt::Before => from_index,
                        InsertAt::After => from_index + 1,
                    };
                    move_segment_to_impl(project, new_id, to_index)
                }
                _ => Ok(created),
            }
        }
        MarkerBehavior::SetTakeState { state } => {
            set_take_state_impl(project, segment_id, take_id, *state)
        }
        MarkerBehavior::PromoteToChapter => match marker_id {
            Some(mid) => toggle_promote_impl(project, segment_id, take_id, mid),
            None => get_impl(project), // no marker context supplied — no-op, see doc comment
        },
        // The Project model already stores Notes addressable by note_id; no backend action.
        MarkerBehavior::NoteAnchor { note_id: _ } => get_impl(project),
        MarkerBehavior::LabelSegment { label } => rename_segment_impl(project, segment_id, label),
    }
}

/// Autosave: persist the project after every successful mutation so a crash or app close never
/// loses curation (segments, takes, keep-states, markers, names). Writes
/// `<data-dir>/autosave/.retakeforge/project.json` with one-deep `.bak` rotation. Failure is
/// logged and never blocks the mutation (data stays in memory).
static AUTOSAVE_REPEATS: crate::local_log::RepeatCounter = crate::local_log::RepeatCounter::new();
static VERB_LOG_REPEATS: crate::local_log::RepeatCounter = crate::local_log::RepeatCounter::new();

pub const SAVE_BEFORE_SWITCH_PREFIX: &str = "Could not save the current project before switching";

fn save_current_project(app: &crate::AppState) -> Result<(), String> {
    use std::sync::atomic::Ordering::SeqCst;
    // The project and its folder are read together when it is this save's turn, so a save that
    // waited never puts an older project over a newer one, or into another folder.
    let project_id = std::cell::Cell::new(0u64);
    let read = || {
        #[cfg(test)]
        {
            app.saves.fetch_add(1, SeqCst);
            let slow = app.slow_save_ms.load(SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(slow));
        }
        let project = app.project.read().ok()?;
        project_id.set(project.id);
        let dir = app.current_project_dir.lock().ok()?.clone();
        // The legacy single `autosave/` slot remains the fallback until a project is opened.
        let dir = dir.unwrap_or_else(|| app.data_dir.join("autosave"));
        Some((dir, project.clone()))
    };
    let mut failure: Option<String> = None;
    let _ = crate::storage::save_newest(read, |saved| match saved {
        Ok(()) => {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            app.last_autosave_epoch_ms.store(now_ms, SeqCst);
            let was_failed = app.autosave_failed.swap(false, SeqCst);
            let repeats = AUTOSAVE_REPEATS.record_recovery();
            if was_failed || repeats > 0 {
                tracing::info!(
                    target: "retakeforge::project",
                    command = "autosave_project",
                    project = project_id.get(),
                    repeats,
                    "Project autosave recovered"
                );
            }
        }
        Err(e) => {
            app.autosave_failed.store(true, SeqCst);
            failure = Some(e.user_message());
            if AUTOSAVE_REPEATS.record_failure() {
                tracing::warn!(
                    target: "retakeforge::project",
                    command = "autosave_project",
                    project = project_id.get(),
                    error = %e.log_summary(),
                    "Project changes not saved to disk"
                );
            }
        }
    });
    match failure {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

/// If the open project has a queued or failed save, persist it before switching projects.
/// Leaves an already-saved project untouched on disk. Always tries saving again first even when
/// `discard_unsaved` is true, and discards only if that retry fails too.
fn flush_current_project_before_switch(
    app: &crate::AppState,
    discard_unsaved: bool,
) -> Result<(), String> {
    use std::sync::atomic::Ordering::SeqCst;
    if !app.saver.is_wanted() && !app.autosave_failed.load(SeqCst) {
        return Ok(());
    }
    match save_current_project(app) {
        Ok(()) => Ok(()),
        Err(_) if discard_unsaved => Ok(()),
        Err(reason) => Err(format!("{SAVE_BEFORE_SWITCH_PREFIX}: {reason}")),
    }
}

pub fn autosave_project(app: &crate::AppState) {
    let _ = save_current_project(app);
}

/// Verb press log: record the exact press time of every structural verb (wall clock, stream time
/// from newest buffered pts, and the GOP counter) so precise per-take trims can be derived later.
/// Cut points currently snap to GOP edges; without these timestamps that precision would be lost.
/// Append-only JSONL next to the autosave; failure logs and never blocks the verb.
pub fn log_verb(app: &crate::AppState, verb: &str, segment_id: Option<u64>, take_id: Option<u64>) {
    use std::io::Write;
    use std::sync::atomic::Ordering::SeqCst;
    let line = serde_json::json!({
        "wall": chrono::Utc::now().to_rfc3339(),
        "stream_ms": app.stats.last_timestamp_ms.load(SeqCst),
        "gops_completed": app.stats.gops_completed.load(SeqCst),
        "verb": verb,
        "segment": segment_id,
        "take": take_id,
    });
    let dir = app.data_dir.join("autosave");
    let res = std::fs::create_dir_all(&dir)
        .and_then(|_| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(dir.join("verb-log.jsonl"))
        })
        .and_then(|mut f| writeln!(f, "{line}"));
    match res {
        Ok(()) => {
            let repeats = VERB_LOG_REPEATS.record_recovery();
            if repeats > 0 {
                tracing::info!(
                    target: "retakeforge::project",
                    command = "log_verb",
                    repeats,
                    "Verb log recovered"
                );
            }
        }
        Err(e) => {
            if VERB_LOG_REPEATS.record_failure() {
                tracing::warn!(
                    target: "retakeforge::project",
                    command = "log_verb",
                    verb,
                    segment = ?segment_id,
                    take = ?take_id,
                    error = ?e.kind(),
                    "Verb timestamp not written to disk"
                );
            }
        }
    }
}

/// The press-time source for verb-boundary stamping: the newest buffered stream pts on the same
/// clock as `Take.buffer_range.*_timestamp_ms`, so a verb press maps onto take timestamps with no
/// wall-clock conversion (identical source to `log_verb`'s `stream_ms`). `0` is the atomic's
/// initial/post-reset value (no stream data has arrived yet) and is treated as unknown rather than
/// press-time-zero.
pub fn press_stream_ms(app: &crate::AppState) -> Option<u64> {
    use std::sync::atomic::Ordering::SeqCst;
    let v = app.stats.last_timestamp_ms.load(SeqCst);
    (v != 0).then_some(v)
}

/// Shift-left press stamping: every structural verb (Retry, +Take, Record-here, Record-after-take,
/// New-segment, Rewind, Start-recording, pause-resume-new-segment) moves
/// `Project.recording_take_id`, either immediately (the successor take is created as a placeholder
/// within the same mutation) or lazily (Start-recording and New-segment only arm the anchor;
/// `live_ensure_recording_take` creates the real take once the first GOP actually arrives). This
/// stamps both sides of that move purely from the before/after project snapshots without changing
/// the pure mutation signatures:
///   - the take that was recording gets `press_ended_ms`, if it still exists and does not already
///     have one (idempotent: a take's recording only ends once; a no-op verb leaves
///     `recording_take_id` unchanged and stamps nothing).
///   - the take now recording gets `press_started_ms` directly, when it already exists in `after`
///     (the common, immediate-creation case).
///   - else (the lazy path) `pending_press_started_ms` is armed so `live_ensure_recording_take`
///     can stamp the real take once it exists.
///
/// Known limitation: the lazy latch is a one-shot, not tied to a specific verb instance. If the
/// user arms it (Start Recording / New Segment) and a long time passes before the next GOP lands,
/// the eventual take's `press_started_ms` reads that stale instant. Acceptable while export does
/// not consume this field yet (see `edl::derive_take_trim`).
///
/// `press_ms` is the stream-time (pts-clock) instant of the press (see `press_stream_ms`), or
/// `None` when no stream data has arrived yet, making this a pure no-op.
pub fn stamp_press_boundary(before: &Project, after: &mut Project, press_ms: Option<u64>) {
    let Some(press_ms) = press_ms else { return };

    if let Some(prior_id) = before.recording_take_id {
        if after.recording_take_id != Some(prior_id) {
            leave_out_the_rest(after, Some(prior_id), &now());
            if let Some(t) = after
                .segments
                .iter_mut()
                .flat_map(|s| s.takes.iter_mut())
                .find(|t| t.id == prior_id)
            {
                if t.press_ended_ms.is_none() {
                    t.press_ended_ms = Some(press_ms);
                }
            }
        }
    }

    match after.recording_take_id {
        Some(new_id) if Some(new_id) != before.recording_take_id => {
            let stamped = after
                .segments
                .iter_mut()
                .flat_map(|s| s.takes.iter_mut())
                .find(|t| t.id == new_id)
                .map(|t| {
                    if t.press_started_ms.is_none() {
                        t.press_started_ms = Some(press_ms);
                    }
                })
                .is_some();
            if !stamped {
                // Shouldn't happen (recording_take_id always points at a real take once set) --
                // guard by arming the latch anyway rather than silently losing the press.
                after.pending_press_started_ms = Some(press_ms);
            } else {
                // An earlier press that still waited for its Take has been overtaken by this one.
                after.pending_press_started_ms = None;
            }
        }
        None if before.recording_take_id.is_some() => {
            // Recording ended with no successor created in THIS mutation (Start-recording's /
            // New-segment's lazy path, or a discard with nothing queued next) -- arm the latch.
            after.pending_press_started_ms = Some(press_ms);
        }
        _ => {}
    }
}

/// Wrap a mutation result: autosave on success, pass through either way.
pub fn autosaved(app: &crate::AppState, r: Result<Project, String>) -> Result<Project, String> {
    let r = r.and_then(|_| crate::recording::after_action(app));
    if r.is_ok() {
        crate::recording::check_footage_again(app);
        autosave_project(app);
    }
    r
}

const UNDO_CAP: usize = 50;

/// Undo stack at the command seam: every user verb pushes the pre-mutation `Project` (per-GOP
/// growth does not, since recording is not an undoable action). A new mutation invalidates the
/// redo branch.
///
/// Undo and redo work mid-recording for verbs that do not touch the currently-recording take's
/// identity or footage (rename, tags, notes, keep-status on a non-recording take, etc.). The live
/// recording take's growth is carried forward into the restored snapshot so footage is never
/// rolled back (`history::Step::restore`), also after recording has ended. Only a verb that actually moved
/// `recording_take_id` (+Take, Retry, New-segment) is refused while still recording, returning an
/// explicit `Err`. See `undo_impl` and `redo_impl`.
pub fn push_undo(app: &crate::AppState, before: Project) {
    if let (Ok(mut u), Ok(mut r)) = (app.undo_stack.lock(), app.redo_stack.lock()) {
        let step = Step::after(before, u.last());
        u.push(step);
        if u.len() > UNDO_CAP {
            let overflow = u.len() - UNDO_CAP;
            u.drain(0..overflow);
        }
        r.clear();
    }
}

/// Wrap a mutation: push the pre-state for undo on success, then autosave.
fn mutated(
    app: &crate::AppState,
    before: Project,
    r: Result<Project, String>,
) -> Result<Project, String> {
    if r.is_ok() {
        push_undo(app, before);
    }
    autosaved(app, r)
}

/// Apply press-boundary stamping and undo push in memory without touching disk, so callers can
/// release a `PauseBarrier` turn before running `autosaved`.
fn mutated_stamped_in_memory(
    app: &crate::AppState,
    before: Project,
    r: Result<Project, String>,
) -> Result<Project, String> {
    let press_ms = press_stream_ms(app);
    let snap = if r.is_ok() {
        let mut project = app.project.write().map_err(|e| e.to_string())?;
        stamp_press_boundary(&before, &mut project, press_ms);
        project.clone()
    } else {
        return r;
    };
    push_undo(app, before);
    Ok(snap)
}

/// Compose `stamp_press_boundary` with `mutated` for a structural verb command: stamp the
/// verb-press boundary on the project itself (using the current stream pts) before the undo-snapshot
/// and autosave, so both persist the stamp.
pub fn mutated_stamped(
    app: &crate::AppState,
    before: Project,
    r: Result<Project, String>,
) -> Result<Project, String> {
    autosaved(app, mutated_stamped_in_memory(app, before, r))
}

pub const UNDO_WHILE_RECORDING_REASON: &str =
    "Undo and Redo work while recording is paused, or after you stop streaming in OBS.";

/// Lock-order invariant: `undo_impl` and `redo_impl` both touch `undo_stack`, `redo_stack`, and
/// `project`. Acquiring them in opposite orders across the two functions would create an AB-BA
/// deadlock under concurrent Cmd+Z / Cmd+Shift+Z invocations on Tauri's multi-thread runtime.
///
/// Both functions therefore acquire all three locks up front in the same fixed global order
/// (`undo_stack`, then `redo_stack`, then `project`) and hold them for the whole operation. Do not
/// change this order in one function without changing it in the other, and do not add a fourth
/// shared lock to either function without extending the same fixed order everywhere it is acquired
/// alongside these three. `saved_groups` comes after `project` everywhere.
fn undo_restore_impl(app: &crate::AppState) -> Result<(Project, bool), String> {
    use std::sync::atomic::Ordering::SeqCst;
    let mut ustack = app.undo_stack.lock().map_err(|e| e.to_string())?;
    let mut rstack = app.redo_stack.lock().map_err(|e| e.to_string())?;
    let Some(step) = ustack.pop() else {
        drop(rstack);
        drop(ustack);
        tracing::info!(target: "retakeforge::project", "Undo: stack empty");
        return get_impl(&app.project).map(|p| (p, false));
    };
    let mut p = app.project.write().map_err(|e| e.to_string())?;
    // Released at once. Saving, below, waits for the project, and a group that arrives holds it first.
    let restored = {
        let groups = app.saved_groups.lock().map_err(|e| e.to_string())?;
        step.restore(
            &p,
            app.assignment_started.load(SeqCst),
            app.is_paused.load(SeqCst),
            &groups,
        )
    };
    let previous = match restored {
        Ok(project) => project,
        Err(e) => {
            ustack.push(step); // refused — don't consume the stack
            tracing::warn!(
                target: "retakeforge::project",
                command = "project_undo",
                project = p.id,
                take = p.recording_take_id.unwrap_or(0),
                error = %e,
                "Undo refused"
            );
            return Err(e);
        }
    };
    rstack.push(Step::after(p.clone(), Some(&step)));
    *p = previous;
    let snap = p.clone();
    drop(p);
    drop(rstack);
    drop(ustack);
    Ok((snap, true))
}

fn redo_restore_impl(app: &crate::AppState) -> Result<(Project, bool), String> {
    use std::sync::atomic::Ordering::SeqCst;
    let mut ustack = app.undo_stack.lock().map_err(|e| e.to_string())?;
    let mut rstack = app.redo_stack.lock().map_err(|e| e.to_string())?;
    let Some(step) = rstack.pop() else {
        drop(rstack);
        drop(ustack);
        tracing::info!(target: "retakeforge::project", "Redo: stack empty");
        return get_impl(&app.project).map(|p| (p, false));
    };
    let mut p = app.project.write().map_err(|e| e.to_string())?;
    // Released at once. Saving, below, waits for the project, and a group that arrives holds it first.
    let restored = {
        let groups = app.saved_groups.lock().map_err(|e| e.to_string())?;
        step.restore(
            &p,
            app.assignment_started.load(SeqCst),
            app.is_paused.load(SeqCst),
            &groups,
        )
    };
    let next = match restored {
        Ok(project) => project,
        Err(e) => {
            rstack.push(step); // refused — don't consume the stack
            tracing::warn!(
                target: "retakeforge::project",
                command = "project_redo",
                project = p.id,
                take = p.recording_take_id.unwrap_or(0),
                error = %e,
                "Redo refused"
            );
            return Err(e);
        }
    };
    // Push current straight onto the undo stack (NOT push_undo — that clears redo).
    let current = Step::after(p.clone(), ustack.last());
    ustack.push(current);
    *p = next;
    let snap = p.clone();
    drop(p);
    drop(rstack);
    drop(ustack);
    Ok((snap, true))
}

fn finish_history_restore(app: &crate::AppState, changed: bool) {
    if changed {
        crate::recording::check_footage(app);
        autosave_project(app);
    }
}

pub fn undo_impl(app: &crate::AppState) -> Result<Project, String> {
    let (snap, changed) = undo_restore_impl(app)?;
    finish_history_restore(app, changed);
    Ok(snap)
}

/// Same fixed lock order as `undo_impl` (see its doc comment): `undo_stack`, then `redo_stack`,
/// then `project`. Must NOT be reordered independently of `undo_impl` (see the invariant above).
pub fn redo_impl(app: &crate::AppState) -> Result<Project, String> {
    let (snap, changed) = redo_restore_impl(app)?;
    finish_history_restore(app, changed);
    Ok(snap)
}

fn undo_when_idle_restore(app: &crate::AppState) -> Result<(Project, bool), String> {
    use std::sync::atomic::Ordering::SeqCst;
    if app.assignment_started.load(SeqCst) && !app.is_paused.load(SeqCst) {
        return Err(UNDO_WHILE_RECORDING_REASON.into());
    }
    undo_restore_impl(app)
}

fn redo_when_idle_restore(app: &crate::AppState) -> Result<(Project, bool), String> {
    use std::sync::atomic::Ordering::SeqCst;
    if app.assignment_started.load(SeqCst) && !app.is_paused.load(SeqCst) {
        return Err(UNDO_WHILE_RECORDING_REASON.into());
    }
    redo_restore_impl(app)
}

/// Undo only when nothing is actively being written into a Take (either not recording, or paused).
pub fn undo_when_idle_impl(app: &crate::AppState) -> Result<Project, String> {
    let (snap, changed) = undo_when_idle_restore(app)?;
    finish_history_restore(app, changed);
    Ok(snap)
}

/// Redo only when nothing is actively being written into a Take (either not recording, or paused).
pub fn redo_when_idle_impl(app: &crate::AppState) -> Result<Project, String> {
    let (snap, changed) = redo_when_idle_restore(app)?;
    finish_history_restore(app, changed);
    Ok(snap)
}

pub const PAUSE_FINISHING_REASON: &str =
    "Still saving the last seconds before pausing. Wait a moment and try again.";

pub const PAUSE_WAIT_LIMIT: std::time::Duration = std::time::Duration::from_secs(4);

/// Hold the barrier turn and RTMP event-apply lock only for the in-memory restore, releasing both
/// before disk checks and autosave so a slow disk never delays incoming groups across Resume.
pub async fn undo_when_idle_locked(app: &crate::AppState) -> Result<Project, String> {
    let (snap, changed) = {
        let _turn = app.pause_barrier.enter(app, PAUSE_WAIT_LIMIT).await?;
        let _event_apply = app.rtmp_server.lock_event_apply_transaction().await;
        undo_when_idle_restore(app)?
    };
    finish_history_restore(app, changed);
    Ok(snap)
}

pub async fn redo_when_idle_locked(app: &crate::AppState) -> Result<Project, String> {
    let (snap, changed) = {
        let _turn = app.pause_barrier.enter(app, PAUSE_WAIT_LIMIT).await?;
        let _event_apply = app.rtmp_server.lock_event_apply_transaction().await;
        redo_when_idle_restore(app)?
    };
    finish_history_restore(app, changed);
    Ok(snap)
}

/// Restore normalization: transient recording state must not survive a relaunch, because the
/// stream, ring buffer, and spool of the previous run are gone and a restored project claiming to
/// record into a take would point capture at GOPs that no longer exist.
pub fn normalize_restored_project(p: &mut Project) {
    // The lazy press-stamp latch is transient like the pointers: a relaunch means whatever verb
    // armed it is gone and the take it would have stamped did not survive. Leaving it set would
    // mis-stamp the next session's first take with a stale press instant.
    // If the app was gone before the recording ended, its last Take ends here.
    leave_out_the_rest(p, p.recording_take_id, &now());
    p.recording_take_id = None;
    p.pending_press_started_ms = None;
    p.rewound = None;
    if matches!(p.status, ProjectStatus::Recording) {
        p.status = ProjectStatus::Draft;
    }
    p.recording_segment_id = None;
    p.recording_insert_after = None;
    // Prune zero-duration takes: placeholders that never received a GOP (for example created by
    // "insert here" while paused, or saved before stream-stop cleanup existed). They have no
    // footage and render as unplayable 00:00 rows in the UI.
    let mut pruned = 0usize;
    for seg in &mut p.segments {
        let before = seg.takes.len();
        seg.takes.retain(|t| t.duration_ms > 0);
        pruned += before - seg.takes.len();
    }
    if pruned > 0 {
        tracing::info!(target: "retakeforge::project", "Restore: pruned {pruned} empty (0:00) take(s)");
    }
}

/// Assign ownership to legacy takes on a clone, persist the complete Project first, and only then
/// install the normalized clone in memory. Existing ownership IDs are immutable. Duplicate IDs or
/// any entropy/storage failure leave the caller's Project unchanged so transcript evidence cannot
/// be associated with an identity that was never durably recorded.
pub fn normalize_and_persist_take_ownership_ids(
    project: &mut Project,
    project_dir: &Path,
) -> Result<bool, String> {
    normalize_take_ownership_ids_with(
        project,
        || TakeOwnershipId::mint().map_err(|error| error.to_string()),
        |candidate| {
            crate::storage::save_project(project_dir, candidate)
                .map_err(|error| format!("could not persist take ownership: {error:?}"))
        },
    )
}

fn normalize_take_ownership_ids_with<M, P>(
    project: &mut Project,
    mut mint: M,
    persist: P,
) -> Result<bool, String>
where
    M: FnMut() -> Result<TakeOwnershipId, String>,
    P: FnOnce(&Project) -> Result<(), String>,
{
    let mut candidate = project.clone();
    let mut owners = std::collections::HashSet::new();
    for take in candidate
        .segments
        .iter()
        .flat_map(|segment| segment.takes.iter())
    {
        if let Some(owner) = &take.take_ownership_id {
            if !owners.insert(owner.clone()) {
                return Err("duplicate take ownership identity in project".into());
            }
        }
    }

    let mut changed = false;
    for take in candidate
        .segments
        .iter_mut()
        .flat_map(|segment| segment.takes.iter_mut())
    {
        if take.take_ownership_id.is_some() {
            continue;
        }
        let owner = mint()?;
        if !owners.insert(owner.clone()) {
            return Err("new take ownership identity collided with an existing take".into());
        }
        take.take_ownership_id = Some(owner);
        changed = true;
    }
    if !changed {
        return Ok(false);
    }
    persist(&candidate)?;
    *project = candidate;
    Ok(true)
}

// ── Tauri command wrappers (extract State, delegate to the impls) ─────────────

/// Return the current project (authoritative state for the frontend store seed).
#[tauri::command]
pub async fn project_get(app: State<'_, crate::AppState>) -> Result<Project, String> {
    get_impl(&app.project)
}

/// Replace the current project with the demo seed and return it. The `?data=live`
/// source's `load()` calls this so a fresh launch has data to drive the smoke test.
/// (Temporary — superseded by real open-project / recording.)
#[tauri::command]
pub async fn project_seed_demo(
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let mutation = app.project_lifecycle.lock_exclusive().await;
    let barrier = crate::transcription::commands::fence_lifecycle(
        &app_handle,
        crate::transcription::coordinator::LifecycleScope::All,
    )
    .await?;
    let _transition = mutation.begin_transition()?;
    let demo = seed_demo_project();
    install_detached_project(app.inner(), &demo)?;
    autosave_project(app.inner());
    drop(_transition);
    drop(barrier);
    Ok(demo)
}

/// Begin RECORDING (assignment): arm buffer→take assignment and create the first segment, so the
/// next GOPs grow takes. Streaming alone is INGEST ONLY — this is the explicit "Start Recording"
/// the user presses in the Segment Explorer (no auto-create on stream start). Idempotent: a second
/// call while already recording is a no-op (won't spawn an extra empty segment).
#[tauri::command]
pub async fn project_start_recording(
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    use std::sync::atomic::Ordering::SeqCst;
    log_verb(app.inner(), "start-recording", None, None);
    let mutation_gate = app.obs_automation.mutation_gate();
    let gate = mutation_gate.lock().await;
    if !app.assignment_started.load(SeqCst) {
        // The stream can have ended while this press waited. Its video would not come any more.
        let now_us = chrono::Utc::now().timestamp_micros().max(0) as u64;
        if !app.stats.ingest_is_live(now_us) {
            return get_impl(&app.project);
        }
        // The footage file has to be ready first. Without it the project would say it is recording
        // while nothing can be saved.
        if let Err(failure) = crate::recording::prepare(app.inner()) {
            crate::recording::refused(app.inner(), &failure);
            return get_impl(&app.project);
        }
    }
    // Append to the last segment by default, or open a new one.
    let new_segment = {
        let s = app.settings.read().map_err(|e| e.to_string())?;
        s.start_recording_new_segment
    };
    crate::recording::arm(app.inner(), new_segment)?;
    // Transcription capture safety: this is the only site that arms assignment (pause/resume never
    // re-arm), so it is the authoritative hold transition. The latch is bumped even on the
    // idempotent re-arm path so any extraction job that observed "not held" before is preempted
    // rather than published.
    app.capture_hold.begin_hold("project_start_recording");
    crate::transcription::commands::preempt_for_capture(&app_handle, app.inner());
    if let Err(error) = app.obs_automation.assignment_changed().await {
        tracing::warn!(target: "retakeforge::obs", "assignment safety update failed: {error}");
    }
    drop(gate);
    // Recording can have ended again by now, so the answer is the project as it is, not as it was.
    let snap = get_impl(&app.project)?;
    autosave_project(app.inner());
    Ok(snap)
}

/// Set a take's state (mirrors projectStore `setTakeState`). Setting Active demotes
/// any prior Active take to Alternative (project_ops invariant).
#[tauri::command]
pub async fn project_set_take_state(
    segment_id: u64,
    take_id: u64,
    state: TakeState,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let (snap, changed) = {
        let _turn = app
            .pause_barrier
            .enter(app.inner(), PAUSE_WAIT_LIMIT)
            .await?;
        set_take_state_in_memory(app.inner(), segment_id, take_id, state)?
    };
    if changed {
        autosaved(app.inner(), Ok(snap))
    } else {
        Ok(snap)
    }
}

fn set_take_state_in_memory(
    app: &crate::AppState,
    segment_id: u64,
    take_id: u64,
    state: TakeState,
) -> Result<(Project, bool), String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    let mut takes = before.segments.iter().flat_map(|s| &s.takes);
    if takes.any(|t| t.id == take_id && t.state == state) {
        // Good on a Take that is Good. Undo would seem to do nothing.
        return Ok((before, false));
    }
    let snap = mutated_stamped_in_memory(
        app,
        before,
        set_take_state_impl(&app.project, segment_id, take_id, state),
    )?;
    Ok((snap, true))
}

pub fn set_take_state(
    app: &crate::AppState,
    segment_id: u64,
    take_id: u64,
    state: TakeState,
) -> Result<Project, String> {
    let (snap, changed) = set_take_state_in_memory(app, segment_id, take_id, state)?;
    if changed {
        autosaved(app, Ok(snap))
    } else {
        Ok(snap)
    }
}

/// Move a segment up/down by `delta` (mirrors `moveSegment`).
#[tauri::command]
pub async fn project_move_segment(
    segment_id: u64,
    delta: i32,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        move_segment_impl(&app.project, segment_id, delta),
    )
}

/// Drag-to-move: drop a segment at an explicit position.
#[tauri::command]
pub async fn project_move_segment_to(
    segment_id: u64,
    to_index: usize,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        move_segment_to_impl(&app.project, segment_id, to_index),
    )
}

/// Rename a segment (persist its custom label; mirrors `renameSegment`). Without this, renames
/// were optimistic-only in the store and the next backend snapshot (move, live capture push)
/// wiped them back to the order-derived "Segment N".
#[tauri::command]
pub async fn project_rename_segment(
    segment_id: u64,
    label: String,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        rename_segment_impl(&app.project, segment_id, &label),
    )
}

/// Resolve the live recording Segment after waiting on the barrier, so commands whose page-side
/// `segment_id` was captured before a deferred "Pause creates a Segment" still target the active Segment.
fn active_recording_segment(project: &Project, fallback: u64) -> u64 {
    let running = project.recording_take_id;
    let holds = |s: &&Segment| s.takes.iter().any(|t| Some(t.id) == running);
    let anchored = |s: &&Segment| Some(s.id) == project.recording_segment_id;
    let segments = &project.segments;
    segments
        .iter()
        .find(holds)
        .or_else(|| segments.iter().find(anchored))
        .or(segments.last())
        .map_or(fallback, |s| s.id)
}

/// Capture verb: append a new (empty, unlabeled) segment.
pub async fn create_segment_after_barrier(app: &crate::AppState) -> Result<Project, String> {
    let snap = {
        let _turn = app.pause_barrier.enter(app, PAUSE_WAIT_LIMIT).await?;
        let before = app.project.read().map_err(|e| e.to_string())?.clone();
        mutated_stamped_in_memory(app, before, create_segment_impl(&app.project))?
    };
    log_verb(app, "new-segment", None, None);
    autosaved(app, Ok(snap))
}

#[tauri::command]
pub async fn project_create_segment(app: State<'_, crate::AppState>) -> Result<Project, String> {
    create_segment_after_barrier(app.inner()).await
}

/// Actions on the running Take that arrive after the recording has ended change nothing.
fn is_recording(app: &crate::AppState) -> bool {
    app.assignment_started
        .load(std::sync::atomic::Ordering::SeqCst)
}

pub async fn retry_after_barrier(
    app: &crate::AppState,
    segment_id: u64,
) -> Result<Project, String> {
    let (snap, target) = {
        let _turn = app.pause_barrier.enter(app, PAUSE_WAIT_LIMIT).await?;
        if !is_recording(app) {
            return get_impl(&app.project);
        }
        let before = app.project.read().map_err(|e| e.to_string())?.clone();
        let target = active_recording_segment(&before, segment_id);
        let snap = mutated_stamped_in_memory(app, before, retry_impl(&app.project, target))?;
        (snap, target)
    };
    log_verb(app, "retry", Some(target), None);
    autosaved(app, Ok(snap))
}

/// Capture verb: Retry — redo this take. The take that was recording is kept as an Alternative
/// (a backup for Cull/Review) and a fresh recording take starts in the segment.
#[tauri::command]
pub async fn project_retry(
    segment_id: u64,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    retry_after_barrier(app.inner(), segment_id).await
}

pub async fn new_take_after_barrier(
    app: &crate::AppState,
    segment_id: u64,
) -> Result<Project, String> {
    let (snap, target) = {
        let _turn = app.pause_barrier.enter(app, PAUSE_WAIT_LIMIT).await?;
        if !is_recording(app) {
            return get_impl(&app.project);
        }
        let before = app.project.read().map_err(|e| e.to_string())?.clone();
        let target = active_recording_segment(&before, segment_id);
        let snap = mutated_stamped_in_memory(app, before, new_take_impl(&app.project, target))?;
        (snap, target)
    };
    log_verb(app, "new-take", Some(target), None);
    autosaved(app, Ok(snap))
}

/// Capture verb: +Take — a new PART. The prior take stays kept (Good/Active); a fresh recording
/// take starts. This is what makes a segment a SEQUENCE of good parts (no supersede), distinct
/// from Retry which demotes the prior to Alternative.
#[tauri::command]
pub async fn project_new_take(
    segment_id: u64,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    new_take_after_barrier(app.inner(), segment_id).await
}

/// Capture verb: "Record here" — move the recording anchor to `segment_id` and start a fresh
/// take there, so live capture records INTO that segment (not just the bottom of the last one).
pub fn record_into_segment_impl(
    project: &RwLock<Project>,
    segment_id: u64,
) -> Result<Project, String> {
    let mut p = project.write().map_err(|e| e.to_string())?;
    let now = now();
    live_record_into_segment(&mut p, segment_id, &now);
    Ok(p.clone())
}

#[tauri::command]
pub async fn project_set_anchor(
    segment_id: u64,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        set_anchor_impl(&app.project, segment_id),
    )
}

#[tauri::command]
pub async fn project_set_anchor_take(
    segment_id: u64,
    take_id: u64,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        set_anchor_take_impl(&app.project, segment_id, take_id),
    )
}

#[tauri::command]
pub async fn project_record_after_take(
    segment_id: u64,
    take_id: u64,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let snap = {
        let _turn = app
            .pause_barrier
            .enter(app.inner(), PAUSE_WAIT_LIMIT)
            .await?;
        if !is_recording(app.inner()) {
            return get_impl(&app.project);
        }
        let before = app.project.read().map_err(|e| e.to_string())?.clone();
        mutated_stamped_in_memory(
            app.inner(),
            before,
            record_after_take_impl(&app.project, segment_id, take_id),
        )?
    };
    log_verb(
        app.inner(),
        "record-after-take",
        Some(segment_id),
        Some(take_id),
    );
    autosaved(app.inner(), Ok(snap))
}

#[tauri::command]
pub async fn project_record_into_segment(
    segment_id: u64,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let snap = {
        let _turn = app
            .pause_barrier
            .enter(app.inner(), PAUSE_WAIT_LIMIT)
            .await?;
        if !is_recording(app.inner()) {
            return get_impl(&app.project);
        }
        let before = app.project.read().map_err(|e| e.to_string())?.clone();
        mutated_stamped_in_memory(
            app.inner(),
            before,
            record_into_segment_impl(&app.project, segment_id),
        )?
    };
    log_verb(app.inner(), "record-here", Some(segment_id), None);
    autosaved(app.inner(), Ok(snap))
}

/// Capture verb: drop a marker on a take.
#[tauri::command]
pub async fn project_add_marker(
    segment_id: u64,
    take_id: u64,
    position_ms: u64,
    label: String,
    behavior: Option<MarkerBehavior>,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        add_marker_impl(
            &app.project,
            segment_id,
            take_id,
            position_ms,
            label,
            behavior,
        ),
    )
}

/// Set a mark in the running Take, capturing stream time at the press before waiting on the barrier.
pub async fn mark_recording_after_barrier(
    app: &crate::AppState,
    behavior: Option<MarkerBehavior>,
) -> Result<Project, String> {
    use std::sync::atomic::Ordering::SeqCst;
    let paused_at_press = app.is_paused.load(SeqCst);
    let pressed_at_ms = press_stream_ms(app);
    let pressed_pause_epoch = app.stats.pauses.load(SeqCst);
    let snap = {
        let _turn = app.pause_barrier.enter(app, PAUSE_WAIT_LIMIT).await?;
        let at_ms = if paused_at_press {
            press_stream_ms(app)
        } else {
            pressed_at_ms
        };
        let epoch = if paused_at_press {
            app.stats.pauses.load(SeqCst)
        } else {
            pressed_pause_epoch
        };
        if let Some(before) = crate::marks::set_at(app, behavior, at_ms, epoch)? {
            push_undo(app, before);
        }
        get_impl(&app.project)?
    };
    autosaved(app, Ok(snap))
}

#[tauri::command]
pub async fn project_mark_recording(
    behavior: Option<MarkerBehavior>,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    mark_recording_after_barrier(app.inner(), behavior).await
}

/// Toggle a marker's promote-to-chapter behavior (mirrors `togglePromote`).
#[tauri::command]
pub async fn project_toggle_promote(
    segment_id: u64,
    take_id: u64,
    marker_id: u64,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        toggle_promote_impl(&app.project, segment_id, take_id, marker_id),
    )
}

/// Move a take within/across segments to an explicit index (mirrors `moveTakeTo`).
#[tauri::command]
pub async fn project_move_take_to(
    segment_id: u64,
    take_id: u64,
    to_segment_id: u64,
    to_index: usize,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        move_take_to_impl(&app.project, segment_id, take_id, to_segment_id, to_index),
    )
}

/// Delete a take — remove it from its segment (distinct from Discard, which only marks keep-status).
/// Non-destructive at the footage layer; undoable via the `mutated` snapshot.
#[tauri::command]
pub async fn project_delete_take(
    segment_id: u64,
    take_id: u64,
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    log_verb(app.inner(), "delete-take", Some(segment_id), Some(take_id));
    let mutation = app.project_lifecycle.lock_exclusive().await;
    let project_id = {
        let project = app.project.read().map_err(|e| e.to_string())?;
        let target_exists = project.segments.iter().any(|segment| {
            segment.id == segment_id && segment.takes.iter().any(|take| take.id == take_id)
        });
        if !target_exists {
            return Err(format!("Take {take_id} not found in segment {segment_id}"));
        }
        project.id
    };
    let barrier = crate::transcription::commands::fence_lifecycle(
        &app_handle,
        crate::transcription::coordinator::LifecycleScope::Take {
            project_id,
            take_id,
        },
    )
    .await?;
    let _transition = mutation.begin_transition()?;
    let before = {
        let project = app.project.read().map_err(|e| e.to_string())?;
        if project.id != project_id
            || !project.segments.iter().any(|segment| {
                segment.id == segment_id && segment.takes.iter().any(|take| take.id == take_id)
            })
        {
            return Err("Project or take changed while delete was waiting".into());
        }
        project.clone()
    };
    let result = mutated(
        app.inner(),
        before,
        delete_take_impl(&app.project, segment_id, take_id),
    );
    drop(_transition);
    drop(barrier);
    result
}

/// Delete a SEGMENT — remove it from the project. Allowed only while it holds zero takes;
/// refused while it is the recording anchor. No transcription fence needed: an empty segment
/// owns no take, so no transcript extraction can reference it. Undoable via the `mutated`
/// snapshot.
#[tauri::command]
pub async fn project_delete_segment(
    segment_id: u64,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    log_verb(app.inner(), "delete-segment", Some(segment_id), None);
    let mutation = app.project_lifecycle.lock_exclusive().await;
    let _transition = mutation.begin_transition()?;
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        delete_segment_impl(&app.project, segment_id),
    )
}

/// Set a marker's label (mirrors `setMarkerLabel`; Export-Prep chapter editing).
#[tauri::command]
pub async fn project_set_marker_label(
    segment_id: u64,
    take_id: u64,
    marker_id: u64,
    label: String,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    mutated(
        app.inner(),
        before,
        set_marker_label_impl(&app.project, segment_id, take_id, marker_id, &label),
    )
}

#[tauri::command]
pub async fn project_set_take_note(
    segment_id: u64,
    take_id: u64,
    text: String,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    match set_take_note_impl(&app.project, segment_id, take_id, &text)? {
        Some(project) => mutated(app.inner(), before, Ok(project)),
        None => Ok(before),
    }
}

/// Unified marker execution entry point: fire a canonical `MarkerBehavior` against the Project
/// model. Mirrors the structural-verb wrappers above (`project_retry`, `project_new_take`, ...)
/// via `mutated_stamped`, so a marker that moves `recording_take_id` (`RetryTake`, `NewTake`, or
/// `SetTakeState` off the recording take) also gets shift-left press stamping just like pressing
/// the equivalent ActionBar button directly. `marker_id` is optional (used only by
/// `PromoteToChapter`).
pub async fn execute_marker_after_barrier(
    app: &crate::AppState,
    segment_id: u64,
    take_id: u64,
    marker_id: Option<u64>,
    behavior: &MarkerBehavior,
) -> Result<Project, String> {
    let (snap, target, mutated) = {
        let _turn = app.pause_barrier.enter(app, PAUSE_WAIT_LIMIT).await?;
        execute_marker_in_memory(app, segment_id, take_id, marker_id, behavior)?
    };
    if mutated {
        log_verb(app, "execute-marker", Some(target), Some(take_id));
        autosaved(app, Ok(snap))
    } else {
        Ok(snap)
    }
}

#[tauri::command]
pub async fn project_execute_marker(
    segment_id: u64,
    take_id: u64,
    marker_id: Option<u64>,
    behavior: MarkerBehavior,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    execute_marker_after_barrier(app.inner(), segment_id, take_id, marker_id, &behavior).await
}

fn execute_marker_in_memory(
    app: &crate::AppState,
    segment_id: u64,
    take_id: u64,
    marker_id: Option<u64>,
    behavior: &MarkerBehavior,
) -> Result<(Project, u64, bool), String> {
    let before = app.project.read().map_err(|e| e.to_string())?.clone();
    let mut target = segment_id;
    if matches!(
        behavior,
        MarkerBehavior::RetryTake { .. } | MarkerBehavior::NewTake
    ) {
        // Like the buttons: these belong to the recording, and not to the Take with the marker.
        if !is_recording(app) {
            return Ok((before, target, false));
        }
        target = active_recording_segment(&before, segment_id);
    }
    let snap = mutated_stamped_in_memory(
        app,
        before,
        execute_marker_behavior_impl(&app.project, target, take_id, marker_id, behavior),
    )?;
    Ok((snap, target, true))
}

pub fn execute_marker(
    app: &crate::AppState,
    segment_id: u64,
    take_id: u64,
    marker_id: Option<u64>,
    behavior: &MarkerBehavior,
) -> Result<Project, String> {
    let (snap, target, mutated) =
        execute_marker_in_memory(app, segment_id, take_id, marker_id, behavior)?;
    if mutated {
        log_verb(app, "execute-marker", Some(target), Some(take_id));
        autosaved(app, Ok(snap))
    } else {
        Ok(snap)
    }
}

// Multi-project CRUD (file-per-project)
// One plain JSON file per project: <data-dir>/projects/project-<id>/.retakeforge/
// project.json (the storage.rs layout). No database: the picker lists real files,
// autosave targets the open project's file, and the last-opened id persists in
// app-state.json so a relaunch boots back into it.

use std::path::{Path, PathBuf};

pub fn projects_root(data_dir: &Path) -> PathBuf {
    data_dir.join("projects")
}

pub fn project_dir_for(data_dir: &Path, id: u64) -> PathBuf {
    projects_root(data_dir).join(format!("project-{id}"))
}

/// Existing project dirs as (id, dir), sorted by id. Unparsable dirs are skipped.
pub fn list_project_dirs(data_dir: &Path) -> Vec<(u64, PathBuf)> {
    let mut out: Vec<(u64, PathBuf)> = std::fs::read_dir(projects_root(data_dir))
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    let id = p
                        .file_name()?
                        .to_str()?
                        .strip_prefix("project-")?
                        .parse::<u64>()
                        .ok()?;
                    crate::storage::has_project(&p).then_some((id, p))
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|(id, _)| *id);
    out
}

/// Last-opened project id, persisted backend-side (`<data-dir>/app-state.json`) so a
/// relaunch boots back into it — the frontend's localStorage is just the UI hint.
pub fn read_last_project_id(data_dir: &Path) -> Option<u64> {
    let raw = std::fs::read_to_string(data_dir.join("app-state.json")).ok()?;
    serde_json::from_str::<serde_json::Value>(&raw).ok()?["lastProjectId"].as_u64()
}

pub fn write_last_project_id(data_dir: &Path, id: u64) {
    let v = serde_json::json!({ "lastProjectId": id });
    if let Err(e) = std::fs::write(data_dir.join("app-state.json"), v.to_string()) {
        tracing::warn!(target: "retakeforge::project", "Could not persist last project id: {e}");
    }
}

/// One-time migration: the pre-CRUD single autosave slot becomes the first REAL project.
/// Runs only when no project dirs exist yet; the legacy file is kept (resiliency).
/// Returns the migrated project's id.
pub fn migrate_legacy_autosave(data_dir: &Path) -> Option<u64> {
    if !list_project_dirs(data_dir).is_empty() {
        return None;
    }
    let legacy = data_dir.join("autosave");
    let p = crate::storage::load_project(&legacy).ok()?;
    let id = p.id.max(1);
    let mut migrated = p;
    migrated.id = id;
    let dir = project_dir_for(data_dir, id);
    match crate::storage::save_project(&dir, &migrated) {
        Ok(()) => {
            tracing::info!(
                "Migrated legacy autosave to project-{id} ({} segment(s))",
                migrated.segments.len()
            );
            write_last_project_id(data_dir, id);
            Some(id)
        }
        Err(e) => {
            tracing::warn!("Legacy autosave migration failed: {e:?}");
            None
        }
    }
}

/// Picker card data for one project file.
#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ProjectSummary {
    pub id: u64,
    pub name: String,
    pub segments: usize,
    pub takes: usize,
    pub modified_at: String,
}

/// Summary of an on-disk project folder whose project file could not be read.
#[derive(serde::Serialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct UnreadableProject {
    pub id: u64,
    pub kind: String,
    pub reason: String,
    pub backup_modified_at: Option<String>,
    pub folder_name: String,
}

#[derive(serde::Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct OpenedBackup {
    pub project: Project,
    pub backup_modified_at: String,
    pub damaged_file_name: Option<String>,
}

pub fn list_projects_impl(app: &crate::AppState) -> Vec<ProjectSummary> {
    list_project_dirs(&app.data_dir)
        .into_iter()
        .filter_map(|(id, dir)| match crate::storage::load_project(&dir) {
            Ok(p) => Some(ProjectSummary {
                id,
                name: p.name.clone(),
                segments: p.segments.len(),
                takes: p.segments.iter().map(|s| s.takes.len()).sum(),
                modified_at: p.modified_at.clone(),
            }),
            Err(e) => {
                tracing::warn!(
                    target: "retakeforge::project",
                    command = "projects_list",
                    project = id,
                    error = %e.log_summary(),
                    "Project file not read and omitted from list"
                );
                None
            }
        })
        .collect()
}

pub fn list_unreadable_projects_impl(app: &crate::AppState) -> Vec<UnreadableProject> {
    list_project_dirs(&app.data_dir)
        .into_iter()
        .filter_map(|(id, dir)| match crate::storage::load_project(&dir) {
            Ok(_) => None,
            Err(e) => {
                let kind = e.reason_kind().to_string();
                let backup_modified_at = if kind == "damaged" {
                    crate::storage::inspect_readable_backup(&dir)
                } else {
                    None
                };
                Some(UnreadableProject {
                    id,
                    kind,
                    reason: e.read_user_message(),
                    backup_modified_at,
                    folder_name: format!("project-{id}"),
                })
            }
        })
        .collect()
}

fn install_detached_project(app: &crate::AppState, project: &Project) -> Result<(), String> {
    let mut project_slot = app.project.write().map_err(|e| e.to_string())?;
    let mut directory_slot = app.current_project_dir.lock().map_err(|e| e.to_string())?;
    *project_slot = project.clone();
    *directory_slot = None;
    crate::recording::forget_stop(app);
    app.takes_missing_footage
        .store(0, std::sync::atomic::Ordering::SeqCst);
    Ok(())
}

/// Make `project` the OPEN one: swap the in-memory slot, retarget autosave to its dir,
/// persist last-opened, clear undo/redo (history is per-project). Opening an existing project
/// passes `save = false` so its files on disk stay byte-for-byte unchanged until the user edits it.
fn install_open_project(
    app: &crate::AppState,
    project: Project,
    dir: PathBuf,
    save: bool,
) -> Result<Project, String> {
    use std::sync::atomic::Ordering::SeqCst;
    {
        let mut project_slot = app.project.write().map_err(|e| e.to_string())?;
        let mut directory_slot = app.current_project_dir.lock().map_err(|e| e.to_string())?;
        *project_slot = project.clone();
        *directory_slot = Some(dir);
    }
    app.autosave_failed.store(false, SeqCst);
    app.saver.clear();
    crate::recording::forget_stop(app);
    crate::recording::check_footage(app);
    write_last_project_id(&app.data_dir, project.id);
    if let Ok(mut u) = app.undo_stack.lock() {
        u.clear();
    }
    if let Ok(mut r) = app.redo_stack.lock() {
        r.clear();
    }
    if save {
        autosave_project(app);
    }
    Ok(project)
}

pub fn create_project_impl(app: &crate::AppState, name: &str) -> Result<Project, String> {
    create_project_with_options(app, name, false)
}

pub fn create_project_with_options(
    app: &crate::AppState,
    name: &str,
    discard_unsaved: bool,
) -> Result<Project, String> {
    use std::sync::atomic::Ordering::SeqCst;
    if app.assignment_started.load(SeqCst) {
        return Err("Stop recording before creating a project".into());
    }
    flush_current_project_before_switch(app, discard_unsaved)?;
    let next_id = list_project_dirs(&app.data_dir)
        .last()
        .map(|(id, _)| id + 1)
        .unwrap_or(1);
    let mut fresh = empty_project();
    fresh.id = next_id;
    fresh.name = if name.trim().is_empty() {
        "New project".into()
    } else {
        name.trim().into()
    };
    let dir = project_dir_for(&app.data_dir, next_id);
    if let Err(e) = crate::storage::save_project(&dir, &fresh) {
        tracing::warn!(
            target: "retakeforge::project",
            command = "project_create",
            project = next_id,
            error = %e.log_summary(),
            "Project not created"
        );
        return Err(e.user_message());
    }
    tracing::info!(
        target: "retakeforge::project",
        command = "project_create",
        project = next_id,
        "Created project-{next_id}"
    );
    install_open_project(app, fresh, dir, false)
}

pub fn open_project_impl(app: &crate::AppState, id: u64) -> Result<Project, String> {
    open_project_with_options(app, id, false)
}

pub fn open_project_with_options(
    app: &crate::AppState,
    id: u64,
    discard_unsaved: bool,
) -> Result<Project, String> {
    use std::sync::atomic::Ordering::SeqCst;
    // Re-entering the project you're ALREADY in (e.g. went "home" to the picker, then clicked
    // back into the same project) is NOT a switch: return the in-memory project untouched. This
    // both (a) avoids a needless disk reload that normalize_restored_project would use to CLOBBER
    // live recording state, and (b) lets you come back mid-record without hitting the switch guard.
    if let Ok(cur) = app.project.read() {
        if cur.id == id {
            return Ok(cur.clone());
        }
    }
    if app.assignment_started.load(SeqCst) {
        return Err("Stop recording before switching projects".into());
    }
    flush_current_project_before_switch(app, discard_unsaved)?;
    let dir = project_dir_for(&app.data_dir, id);
    let mut p = crate::storage::load_project(&dir).map_err(|e| {
        tracing::warn!(
            target: "retakeforge::project",
            command = "project_open",
            project = id,
            error = %e.log_summary(),
            "Project not opened"
        );
        e.read_user_message()
    })?;
    normalize_restored_project(&mut p);
    if let Err(error) = normalize_and_persist_take_ownership_ids(&mut p, &dir) {
        tracing::warn!(
            target: "retakeforge::project",
            project_id = id,
            error = %error,
            "Project opened without complete transcript ownership; affected takes are not transcribable"
        );
    }
    tracing::info!(
        target: "retakeforge::project",
        command = "project_open",
        project = id,
        "Opened project-{id}"
    );
    install_open_project(app, p, dir, false)
}

pub fn rename_project_file_impl(app: &crate::AppState, id: u64, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(());
    }
    let is_current = app.project.read().map_err(|e| e.to_string())?.id == id;
    if is_current {
        {
            let mut p = app.project.write().map_err(|e| e.to_string())?;
            p.name = name.to_string();
            p.modified_at = now();
        }
        autosave_project(app);
        return Ok(());
    }
    let dir = project_dir_for(&app.data_dir, id);
    let mut p = crate::storage::load_project(&dir).map_err(|e| {
        tracing::warn!(
            target: "retakeforge::project",
            command = "project_rename_file",
            project = id,
            error = %e.log_summary(),
            "Project not renamed"
        );
        e.read_user_message()
    })?;
    p.name = name.to_string();
    p.modified_at = now();
    crate::storage::save_project(&dir, &p).map_err(|e| {
        tracing::warn!(
            target: "retakeforge::project",
            command = "project_rename_file",
            project = id,
            error = %e.log_summary(),
            "Project rename not saved"
        );
        e.user_message()
    })
}

/// Delete archives rather than unlinking: move the whole project dir to
/// `<data>/archived-projects/` so it leaves the picker without destroying data (recoverable by
/// restoring the dir). Refused while recording; if it is the open project, detach the autosave
/// target so it cannot be resurrected.
pub fn archive_project_impl(app: &crate::AppState, id: u64) -> Result<(), String> {
    use std::sync::atomic::Ordering::SeqCst;
    if app.assignment_started.load(SeqCst) {
        return Err("Stop recording before deleting a project".into());
    }
    let dir = project_dir_for(&app.data_dir, id);
    if !dir.exists() {
        return Err(format!("project-{id} not found"));
    }
    let archive_root = app.data_dir.join("archived-projects");
    std::fs::create_dir_all(&archive_root).map_err(|e| format!("{e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let archive_name = format!("project-{id}-{stamp}");
    let dest = archive_root.join(&archive_name);
    std::fs::rename(&dir, &dest).map_err(|e| {
        tracing::warn!(
            target: "retakeforge::project",
            command = "project_delete",
            project = id,
            error = ?e.kind(),
            "Project not archived"
        );
        "Could not archive the project. Check folder permissions and try again.".to_string()
    })?;
    let was_open = {
        let mut project_slot = app.project.write().map_err(|e| e.to_string())?;
        let mut directory_slot = app.current_project_dir.lock().map_err(|e| e.to_string())?;
        let was_open = project_slot.id == id || directory_slot.as_deref() == Some(dir.as_path());
        if was_open {
            *project_slot = empty_project();
            *directory_slot = None;
        }
        was_open
    };
    if was_open {
        crate::recording::forget_stop(app);
        app.takes_missing_footage.store(0, SeqCst);
        if let Ok(mut undo) = app.undo_stack.lock() {
            undo.clear();
        }
        if let Ok(mut redo) = app.redo_stack.lock() {
            redo.clear();
        }
    }
    tracing::info!(
        target: "retakeforge::project",
        command = "project_delete",
        project = id,
        archive = %archive_name,
        "Archived project-{id}"
    );
    Ok(())
}

#[tauri::command]
pub async fn projects_list(app: State<'_, crate::AppState>) -> Result<Vec<ProjectSummary>, String> {
    Ok(list_projects_impl(app.inner()))
}

#[tauri::command]
pub async fn unreadable_projects_list(
    app: State<'_, crate::AppState>,
) -> Result<Vec<UnreadableProject>, String> {
    Ok(list_unreadable_projects_impl(app.inner()))
}

/// Archive a project and return the refreshed list (so the picker updates in one round-trip).
#[tauri::command]
pub async fn project_delete(
    id: u64,
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Vec<ProjectSummary>, String> {
    let mutation = app.project_lifecycle.lock_exclusive().await;
    let is_current = app.project.read().map_err(|e| e.to_string())?.id == id;
    if is_current {
        let barrier = crate::transcription::commands::fence_lifecycle(
            &app_handle,
            crate::transcription::coordinator::LifecycleScope::Project(id),
        )
        .await?;
        let _transition = mutation.begin_transition()?;
        archive_project_impl(app.inner(), id)?;
        let projects = list_projects_impl(app.inner());
        drop(_transition);
        drop(barrier);
        Ok(projects)
    } else {
        let _mutation = mutation;
        let barrier = crate::transcription::commands::fence_lifecycle(
            &app_handle,
            crate::transcription::coordinator::LifecycleScope::Project(id),
        )
        .await?;
        archive_project_impl(app.inner(), id)?;
        let projects = list_projects_impl(app.inner());
        drop(barrier);
        Ok(projects)
    }
}

/// One archived project entry. `archive` is the on-disk dir name (`project-{id}-{stamp}`), used
/// as the stable restore handle.
#[derive(serde::Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ArchivedSummary {
    pub archive: String,
    pub name: String,
    pub segments: usize,
    pub takes: usize,
    pub modified_at: String,
}

fn archived_root(data_dir: &Path) -> PathBuf {
    data_dir.join("archived-projects")
}

pub fn list_archived_impl(app: &crate::AppState) -> Vec<ArchivedSummary> {
    let root = archived_root(&app.data_dir);
    let mut out: Vec<ArchivedSummary> = std::fs::read_dir(&root)
        .map(|rd| {
            rd.flatten()
                .filter_map(|e| {
                    let p = e.path();
                    let archive = p.file_name()?.to_str()?.to_string();
                    if !archive.starts_with("project-") {
                        return None;
                    }
                    let proj = crate::storage::load_project(&p).ok()?;
                    Some(ArchivedSummary {
                        archive,
                        name: proj.name.clone(),
                        segments: proj.segments.len(),
                        takes: proj.segments.iter().map(|s| s.takes.len()).sum(),
                        modified_at: proj.modified_at.clone(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    // newest archives first (the stamp suffix sorts lexically ~ chronologically)
    out.sort_by(|a, b| b.archive.cmp(&a.archive));
    out
}

/// Restore an archived project back into the active list under a FRESH id (so it can't
/// collide with a project created since it was archived). Refused while recording.
pub fn restore_archived_impl(app: &crate::AppState, archive: &str) -> Result<(), String> {
    use std::sync::atomic::Ordering::SeqCst;
    if app.assignment_started.load(SeqCst) {
        return Err("Stop recording before restoring a project".into());
    }
    if archive.contains('/') || archive.contains('\\') || archive.contains("..") {
        return Err("Invalid archive name".into());
    }
    let src = archived_root(&app.data_dir).join(archive);
    if !src.exists() {
        return Err(format!("Archived project {archive} not found"));
    }
    let next_id = list_project_dirs(&app.data_dir)
        .last()
        .map(|(id, _)| id + 1)
        .unwrap_or(1);
    let dest = project_dir_for(&app.data_dir, next_id);
    std::fs::rename(&src, &dest).map_err(|e| format!("Could not restore {archive}: {e}"))?;
    // Rewrite the id so the project file is internally consistent with its new dir.
    if let Ok(mut p) = crate::storage::load_project(&dest) {
        p.id = next_id;
        let _ = crate::storage::save_project(&dest, &p);
    }
    tracing::info!(target: "retakeforge::project", "Restored archived {archive} → project-{next_id}");
    Ok(())
}

/// PERMANENTLY delete an archived project from disk — the explicit "empty the trash" action.
/// The archive is the safety net (`delete = archive, never unlink`); this is the deliberate,
/// confirmed erase. Guarded three ways: the name can hold no path separators or `..`, must be a
/// `project-*` dir, and the resolved path must still live DIRECTLY inside the archive root.
pub fn delete_archived_impl(app: &crate::AppState, archive: &str) -> Result<(), String> {
    if archive.contains('/')
        || archive.contains('\\')
        || archive.contains("..")
        || !archive.starts_with("project-")
    {
        return Err("Invalid archive name".into());
    }
    let root = archived_root(&app.data_dir);
    let target = root.join(archive);
    // Defense in depth: never delete anything that isn't a direct child of the archive folder.
    if target.parent() != Some(root.as_path()) {
        return Err("Refusing to delete outside the archive folder".into());
    }
    if !target.exists() {
        return Err(format!("Archived project {archive} not found"));
    }
    std::fs::remove_dir_all(&target).map_err(|e| format!("Could not delete {archive}: {e}"))?;
    tracing::warn!(target: "retakeforge::project", "Permanently deleted archived {archive}");
    Ok(())
}

#[tauri::command]
pub async fn archived_projects_list(
    app: State<'_, crate::AppState>,
) -> Result<Vec<ArchivedSummary>, String> {
    Ok(list_archived_impl(app.inner()))
}

/// Permanently delete one archive; returns the refreshed archived list so the view updates.
#[tauri::command]
pub async fn archived_project_delete(
    archive: String,
    app: State<'_, crate::AppState>,
) -> Result<Vec<ArchivedSummary>, String> {
    let _mutation = app.project_lifecycle.lock_exclusive().await;
    delete_archived_impl(app.inner(), &archive)?;
    Ok(list_archived_impl(app.inner()))
}

/// Restore an archive; returns the refreshed ACTIVE list so the picker updates at once.
#[tauri::command]
pub async fn project_restore(
    archive: String,
    app: State<'_, crate::AppState>,
) -> Result<Vec<ProjectSummary>, String> {
    let _mutation = app.project_lifecycle.lock_exclusive().await;
    restore_archived_impl(app.inner(), &archive)?;
    Ok(list_projects_impl(app.inner()))
}

#[tauri::command]
pub async fn project_create(
    name: String,
    discard_unsaved: Option<bool>,
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let mutation = app.project_lifecycle.lock_exclusive().await;
    let barrier = crate::transcription::commands::fence_lifecycle(
        &app_handle,
        crate::transcription::coordinator::LifecycleScope::All,
    )
    .await?;
    let _transition = mutation.begin_transition()?;
    let discard = discard_unsaved.unwrap_or(false);
    let handle = app_handle.clone();
    let result = tokio::task::spawn_blocking(move || {
        create_project_with_options(&handle.state::<crate::AppState>(), &name, discard)
    })
    .await
    .map_err(|e| format!("Project create worker failed: {e}"))?;
    drop(_transition);
    drop(barrier);
    result
}

pub fn open_project_backup_impl(app: &crate::AppState, id: u64) -> Result<OpenedBackup, String> {
    open_project_backup_with_options(app, id, false)
}

pub fn open_project_backup_with_options(
    app: &crate::AppState,
    id: u64,
    discard_unsaved: bool,
) -> Result<OpenedBackup, String> {
    use std::sync::atomic::Ordering::SeqCst;
    if app.assignment_started.load(SeqCst) {
        return Err("Stop recording before switching projects".into());
    }
    if app.project.read().ok().is_some_and(|cur| cur.id != id) {
        flush_current_project_before_switch(app, discard_unsaved)?;
    }
    let dir = project_dir_for(&app.data_dir, id);
    let opened = crate::storage::open_project_backup(&dir).map_err(|e| {
        tracing::warn!(
            target: "retakeforge::project",
            command = "project_open_backup",
            project = id,
            error = %e.log_summary(),
            "Project backup not opened"
        );
        e.user_message()
    })?;
    let mut p = opened.project;
    normalize_restored_project(&mut p);
    if let Err(error) = normalize_and_persist_take_ownership_ids(&mut p, &dir) {
        tracing::warn!(
            target: "retakeforge::project",
            project_id = id,
            error = %error,
            "Project backup opened without complete transcript ownership; affected takes are not transcribable"
        );
    }
    p.last_opened_at = now();
    tracing::info!(
        target: "retakeforge::project",
        command = "project_open_backup",
        project = id,
        "Opened backup copy for project-{id}"
    );
    let installed = install_open_project(app, p, dir, true)?;
    Ok(OpenedBackup {
        project: installed,
        backup_modified_at: opened.backup_modified_at,
        damaged_file_name: opened.damaged_file_name,
    })
}

#[tauri::command]
pub async fn project_open_backup(
    id: u64,
    discard_unsaved: Option<bool>,
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<OpenedBackup, String> {
    let mutation = app.project_lifecycle.lock_exclusive().await;
    let barrier = crate::transcription::commands::fence_lifecycle(
        &app_handle,
        crate::transcription::coordinator::LifecycleScope::All,
    )
    .await?;
    let _transition = mutation.begin_transition()?;
    let discard = discard_unsaved.unwrap_or(false);
    let handle = app_handle.clone();
    let result = tokio::task::spawn_blocking(move || {
        open_project_backup_with_options(&handle.state::<crate::AppState>(), id, discard)
    })
    .await
    .map_err(|e| format!("Project backup worker failed: {e}"))?;
    drop(_transition);
    drop(barrier);
    result
}

#[tauri::command]
pub async fn project_open(
    id: u64,
    discard_unsaved: Option<bool>,
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    // Acquire exclusive ownership before the no-op decision. A second open cannot
    // invalidate this identity check. The odd transition starts only after the
    // transcript fence has drained, immediately before the context swap.
    let mutation = app.project_lifecycle.lock_exclusive().await;
    let current_id = app.project.read().map_err(|e| e.to_string())?.id;
    if current_id == id {
        return open_project_impl(app.inner(), id);
    }
    let barrier = crate::transcription::commands::fence_lifecycle(
        &app_handle,
        crate::transcription::coordinator::LifecycleScope::All,
    )
    .await?;
    let _transition = mutation.begin_transition()?;
    let discard = discard_unsaved.unwrap_or(false);
    let handle = app_handle.clone();
    let result = tokio::task::spawn_blocking(move || {
        open_project_with_options(&handle.state::<crate::AppState>(), id, discard).map_err(|e| {
            tracing::warn!(target: "retakeforge::project", "project_open({id}) refused/failed: {e}");
            e
        })
    })
    .await
    .map_err(|e| format!("Project open worker failed: {e}"))?;
    if result.is_ok() {
        let dir = project_dir_for(&app.data_dir, id);
        crate::transcription::commands::recover_project_storage(&dir);
    }
    drop(_transition);
    drop(barrier);
    result
}

#[tauri::command]
pub async fn project_rename_file(
    id: u64,
    name: String,
    app: State<'_, crate::AppState>,
) -> Result<(), String> {
    let _mutation = app.project_lifecycle.lock_exclusive().await;
    rename_project_file_impl(app.inner(), id, &name)
}

/// New project: archive the current autosave (timestamped, nothing lost) and reset to an empty
/// project. Clears the backend project slot so "New project" never inherits old segments or takes.
/// Refused while recording.
pub fn new_project_impl(app: &crate::AppState) -> Result<Project, String> {
    use std::sync::atomic::Ordering::SeqCst;
    if app.assignment_started.load(SeqCst) {
        return Err("Stop recording before starting a new project".into());
    }
    let dir = app.data_dir.join("autosave").join(".retakeforge");
    let cur = dir.join("project.json");
    if cur.exists() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let archived_name = format!("project-archived-{stamp}.json");
        let archived = dir.join(&archived_name);
        match std::fs::copy(&cur, &archived) {
            Ok(_) => {
                tracing::info!(
                    target: "retakeforge::project",
                    command = "project_new",
                    archive = %archived_name,
                    "Archived prior autosave"
                )
            }
            Err(e) => {
                tracing::warn!(
                    target: "retakeforge::project",
                    command = "project_new",
                    error = ?e.kind(),
                    "Prior autosave not archived"
                )
            }
        }
    }
    let fresh = empty_project();
    install_detached_project(app, &fresh)?;
    if let Ok(mut u) = app.undo_stack.lock() {
        u.clear();
    }
    if let Ok(mut r) = app.redo_stack.lock() {
        r.clear();
    }
    autosave_project(app);
    Ok(fresh)
}

#[tauri::command]
pub async fn project_new(
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let mutation = app.project_lifecycle.lock_exclusive().await;
    let barrier = crate::transcription::commands::fence_lifecycle(
        &app_handle,
        crate::transcription::coordinator::LifecycleScope::All,
    )
    .await?;
    let _transition = mutation.begin_transition()?;
    let result = new_project_impl(app.inner());
    drop(_transition);
    drop(barrier);
    result
}

/// Undo the last user verb while recording is paused or stopped. Serializes with incoming GOP
/// commits only during the in-memory restore, releasing the lock before disk checks and autosave.
#[tauri::command]
pub async fn project_undo(
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let restored = {
        let _turn = app
            .pause_barrier
            .enter(app.inner(), PAUSE_WAIT_LIMIT)
            .await?;
        let mutation = app.project_lifecycle.lock_exclusive().await;
        let barrier = crate::transcription::commands::fence_lifecycle(
            &app_handle,
            crate::transcription::coordinator::LifecycleScope::All,
        )
        .await?;
        let res = {
            let _event_apply = app.rtmp_server.lock_event_apply_transaction().await;
            let _transition = mutation.begin_transition()?;
            undo_when_idle_restore(app.inner())
        };
        drop(barrier);
        res
    };
    let (snap, changed) = restored?;
    finish_history_restore(app.inner(), changed);
    Ok(snap)
}

/// Redo the last undone verb while recording is paused or stopped. Same serialization as undo.
#[tauri::command]
pub async fn project_redo(
    app_handle: tauri::AppHandle,
    app: State<'_, crate::AppState>,
) -> Result<Project, String> {
    let restored = {
        let _turn = app
            .pause_barrier
            .enter(app.inner(), PAUSE_WAIT_LIMIT)
            .await?;
        let mutation = app.project_lifecycle.lock_exclusive().await;
        let barrier = crate::transcription::commands::fence_lifecycle(
            &app_handle,
            crate::transcription::coordinator::LifecycleScope::All,
        )
        .await?;
        let res = {
            let _event_apply = app.rtmp_server.lock_event_apply_transaction().await;
            let _transition = mutation.begin_transition()?;
            redo_when_idle_restore(app.inner())
        };
        drop(barrier);
        res
    };
    let (snap, changed) = restored?;
    finish_history_restore(app.inner(), changed);
    Ok(snap)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    const NOW: &str = "2026-05-26T00:00:00.000Z";

    fn take(id: u64, state: TakeState, markers: Vec<Marker>) -> Take {
        Take {
            id,
            segment_id: 1,
            state,
            duration_ms: 1000,
            buffer_range: BufferRange {
                first_gop_index: 0,
                last_gop_index: 0,
                start_timestamp_ms: 0,
                end_timestamp_ms: 1000,
            },
            markers,
            notes: vec![],
            tags: vec![],
            moved_from: None,
            recorded_at: NOW.into(),
            modified_at: NOW.into(),
            press_started_ms: None,
            press_ended_ms: None,
            discarded_running: false,
            media_source_id: None,
            media_generation: None,
            take_ownership_id: Some(TakeOwnershipId::fixture(u128::from(id) + 1)),
        }
    }

    fn marker(id: u64, promoted: bool) -> Marker {
        Marker {
            id,
            take_id: 2,
            position_ms: 500,
            marker_type: MarkerType::Flag,
            label: "m".into(),
            behavior: promoted.then_some(MarkerBehavior::PromoteToChapter),
            color: None,
            created_at: NOW.into(),
            modified_at: NOW.into(),
        }
    }

    fn project_with(takes: Vec<Take>) -> RwLock<Project> {
        let mut p = empty_project();
        p.segments.push(Segment {
            id: 1,
            label: Some("Intro".into()),
            takes,
            notes: vec![],
            tags: vec![],
            order: 1,
            created_at: NOW.into(),
            modified_at: NOW.into(),
        });
        RwLock::new(p)
    }

    // ── live capture pipeline: simulate the RTMP GOP handler (main.rs) without OBS/GUI ──
    // `push_gop` runs exactly what the handler runs per GOP: find/create the recording take
    // (last segment's Active take), then extend it. So these assert real capture BEHAVIOR
    // (retry grows a new take, new-segment moves recording, the take timer counts the take)
    // in CI — no live stream needed.
    /// Fixed synthetic source identity every test GOP is committed under.
    const TEST_SOURCE: crate::buffer::SourceId =
        match crate::buffer::SourceId::from_u128(0x5eed_0000_0000_0000_0000_0000_0000_0001) {
            Some(id) => id,
            None => unreachable!(),
        };

    fn push_gop(lock: &RwLock<Project>, seq: u64, pts_ms: u64) {
        // Default synthetic GOP span = 1000ms (a 1s keyframe interval). resume_continue=false.
        push_gop_dur(lock, seq, pts_ms, 1000);
    }
    fn push_gop_dur(lock: &RwLock<Project>, seq: u64, pts_ms: u64, gop_ms: u64) {
        // Every group before this one was as long, unless the test says otherwise.
        push_gop_after(lock, seq, pts_ms, gop_ms, gop_ms);
    }
    fn push_gop_after(lock: &RwLock<Project>, seq: u64, pts_ms: u64, gop_ms: u64, before_ms: u64) {
        let mut project = lock.write().unwrap();
        let running = project.recording_take_id;
        let mut takes = project.segments.iter().flat_map(|s| &s.takes);
        let last_end_ms = takes
            .find(|t| Some(t.id) == running && t.duration_ms > 0)
            .map(|t| t.buffer_range.end_timestamp_ms + before_ms);
        live_apply_gop(
            &mut project,
            false,
            seq,
            pts_ms,
            gop_ms,
            last_end_ms,
            false,
            TEST_SOURCE,
            NOW,
        )
        .expect("test GOP binds under the fixed test source");
    }
    #[test]
    fn spool_failure_disarms_and_does_not_extend_project() {
        use std::sync::atomic::{AtomicBool, Ordering};

        let mut project = empty_project();
        live_start_segment(&mut project, true, NOW);
        let assignment_started = AtomicBool::new(true);
        let integrity_error = AtomicBool::new(false);
        let result = after_durable_gop_commit(
            &assignment_started,
            &integrity_error,
            true,
            false,
            Err("simulated spool failure".to_string()),
            || {
                live_apply_gop(
                    &mut project,
                    false,
                    7,
                    7_000,
                    1_000,
                    None,
                    false,
                    TEST_SOURCE,
                    NOW,
                )
            },
        );

        assert_eq!(result.unwrap_err(), "simulated spool failure");
        assert!(!assignment_started.load(Ordering::SeqCst));
        assert!(integrity_error.load(Ordering::SeqCst));
        assert!(project
            .segments
            .iter()
            .all(|segment| segment.takes.is_empty()));
        assert!(project.recording_take_id.is_none());
    }

    /// First GOP after a pause→resume (continue mode): resume_continue=true → must NOT auto-split.
    fn push_gop_resume(lock: &RwLock<Project>, seq: u64, pts_ms: u64) {
        live_apply_gop(
            &mut lock.write().unwrap(),
            false,
            seq,
            pts_ms,
            1000,
            None,
            true,
            TEST_SOURCE,
            NOW,
        )
        .expect("resume GOP binds under the fixed test source");
    }
    fn start_stream(lock: &RwLock<Project>) {
        // Default Start Recording (start_recording_new_segment=false): append to the last segment
        // (creates segment 1 on an empty project).
        live_start_segment(&mut lock.write().unwrap(), false, NOW);
    }
    fn start_stream_new_seg(lock: &RwLock<Project>) {
        live_start_segment(&mut lock.write().unwrap(), true, NOW);
    }

    #[test]
    fn live_stream_grows_a_single_take() {
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..5u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // pts 1000..5000
        let p = lock.read().unwrap();
        assert_eq!(p.segments.len(), 1);
        let t = &p.segments[0].takes[0];
        assert_eq!(t.state, TakeState::Active);
        assert_eq!(t.buffer_range.start_timestamp_ms, 1000);
        assert_eq!(t.buffer_range.end_timestamp_ms, 5000);
        assert_eq!(t.duration_ms, 5000); // 5 GOPs × 1s of real footage (gap-free sum)
        assert_eq!(t.buffer_range.first_gop_index, 0);
        assert_eq!(t.buffer_range.last_gop_index, 4);
    }

    #[test]
    fn live_take_duration_is_gap_free_sum_not_pts_span() {
        // A take's duration = the SUM of each GOP's own intra-frame span, NOT last_pts - start_pts.
        // 5 contiguous 1s GOPs = 5s of footage. (The OBS pts span would over-count any gap; here
        // there is none, but the model is gap-free by construction.)
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..5u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let p = lock.read().unwrap();
        let t = &p.segments[0].takes[0];
        assert_eq!(t.duration_ms, 5000);
        assert_eq!(t.buffer_range.end_timestamp_ms, 5000); // true pts still tracked
    }

    #[test]
    fn live_auto_splits_on_a_forward_pts_discontinuity() {
        // OBS pts is the ABSOLUTE stream clock; a drop/reconnect makes it JUMP. The take must SPLIT
        // at the discontinuity (not absorb a 147-min span) so every take is a contiguous, seekable
        // run. Here a +158s forward jump after 3 contiguous GOPs freezes take 1 and starts take 2.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        push_gop(&lock, 0, 1000);
        push_gop(&lock, 1, 2000);
        push_gop(&lock, 2, 3000); // take 1: 3 contiguous GOPs
        push_gop(&lock, 3, 161000); // +158s discontinuity -> SPLIT
        push_gop(&lock, 4, 162000);
        push_gop(&lock, 5, 163000); // take 2 grows
        let p = lock.read().unwrap();
        let seg = &p.segments[0];
        assert_eq!(
            seg.takes.len(),
            2,
            "the discontinuity split into a second take"
        );
        assert_eq!(seg.takes[0].buffer_range.last_gop_index, 2); // take 1 froze before the gap
        assert_eq!(seg.takes[0].duration_ms, 3000); // 3 GOPs of REAL footage, not the 162s span
        assert_eq!(seg.takes[1].buffer_range.first_gop_index, 3); // take 2 starts AFTER the gap
        assert_eq!(seg.takes[1].buffer_range.start_timestamp_ms, 161000);
        assert_eq!(seg.takes[1].duration_ms, 3000);
        assert_eq!(p.recording_take_id, Some(seg.takes[1].id));
    }

    #[test]
    fn live_auto_splits_on_a_backward_pts_jump() {
        // A reconnect can reset the pts clock LOWER than the previous GOP; a `delta > threshold`
        // test on a positive number would miss it, so a non-advancing pts is an unconditional split.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        push_gop(&lock, 0, 100000);
        push_gop(&lock, 1, 101000);
        push_gop(&lock, 2, 102000); // take 1 deep in the stream
        push_gop(&lock, 3, 500); // pts RESET lower -> split
        push_gop(&lock, 4, 1500);
        let p = lock.read().unwrap();
        assert_eq!(p.segments[0].takes.len(), 2, "a backward pts jump splits");
        assert_eq!(p.segments[0].takes[1].buffer_range.start_timestamp_ms, 500);
    }

    #[test]
    fn live_does_not_split_a_slow_keyframe_interval() {
        // A long keyframe interval (5s here) must not shatter into 1-GOP takes. Two starts are 5s
        // apart, but nothing is missing between them.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..6u64 {
            push_gop_dur(&lock, i, 5000 * (i + 1), 5000);
        } // 5s GOPs, 5s apart
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments[0].takes.len(),
            1,
            "a slow keyframe interval stays ONE take"
        );
        assert_eq!(p.segments[0].takes[0].duration_ms, 30000); // 6 x 5s of real footage
    }

    #[test]
    fn a_short_last_group_stays_in_its_take_and_a_gap_still_splits() {
        for (pts_ms, takes) in [(15_000, 1), (15_300, 1), (18_000, 1), (18_001, 2)] {
            let lock = RwLock::new(empty_project());
            start_stream(&lock);
            for i in 0..3u64 {
                push_gop_dur(&lock, i, 5000 * i, 5000);
            }
            // Stop comes soon after a keyframe, so the last group is short.
            push_gop_after(&lock, 3, pts_ms, 700, 5000);
            let p = lock.read().unwrap();
            assert_eq!(p.segments[0].takes.len(), takes, "at {pts_ms}");
        }
    }

    #[test]
    fn live_split_burst_leaves_no_empty_takes() {
        // A discontinuity BURST (consecutive jumps) must not stack empty 0:00 takes. Because
        // duration is the per-GOP span, every take that received a GOP has duration > 0.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        push_gop(&lock, 0, 1000);
        push_gop(&lock, 1, 2000); // take 1
        push_gop(&lock, 2, 500000); // split -> take 2
        push_gop(&lock, 3, 999000); // split -> take 3
        push_gop(&lock, 4, 1500000); // split -> take 4
        let p = lock.read().unwrap();
        let takes: Vec<_> = p.segments.iter().flat_map(|s| &s.takes).collect();
        assert!(takes.len() >= 4, "each discontinuity started a fresh take");
        for t in takes {
            assert!(
                t.duration_ms > 0,
                "no take should be left at 0:00 (duration {})",
                t.duration_ms
            );
        }
    }

    #[test]
    fn live_resume_then_discontinuity_does_not_double_split() {
        // After a MANUAL pause->resume (live_resume cleared recording_take_id), the first
        // post-resume GOP carries a big pts jump but must NOT also auto-split — the fresh take has
        // no footage yet (the duration_ms==0 guard), so it can't be split off.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        live_resume(&mut lock.write().unwrap(), false, NOW); // manual resume -> fresh take pending
        push_gop(&lock, 3, 500000); // big jump, but it's the fresh take's FIRST GOP
        push_gop(&lock, 4, 501000);
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments[0].takes.len(),
            2,
            "resume made take 2; the jump didn't add a 3rd"
        );
    }

    #[test]
    fn live_resume_starts_a_fresh_take_not_growing_the_old_one() {
        // Regression: pause/resume in split mode must start a new take in the Project model,
        // otherwise the same take grows across the pause gap and spans the whole session on the
        // absolute OBS stream clock.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take 1: pts 1000..3000
          // resume with pause_creates_segment = false → a fresh take in the SAME segment
        live_resume(&mut lock.write().unwrap(), false, NOW);
        // GOPs after the pause carry a big pts jump (OBS kept clocking through the pause gap)
        for i in 3..6u64 {
            push_gop(&lock, i, 200_000 + 1000 * (i + 1));
        } // pts ~203s..205s
        let p = lock.read().unwrap();
        let seg = &p.segments[0];
        assert_eq!(
            seg.takes.len(),
            2,
            "resume starts a NEW take, not growing take 1 across the gap"
        );
        assert_eq!(seg.takes[0].buffer_range.end_timestamp_ms, 3000); // take 1 frozen before the pause
        assert!(
            seg.takes[1].duration_ms < 5000,
            "take 2 is its own short take, not the 200s pts span"
        );
        assert_eq!(p.recording_take_id, Some(seg.takes[1].id)); // capture steered to the fresh take
    }

    #[test]
    fn live_resume_creates_segment_when_configured() {
        // pause_creates_segment = true (default): the fresh take lands in a NEW segment.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        live_resume(&mut lock.write().unwrap(), true, NOW);
        for i in 3..6u64 {
            push_gop(&lock, i, 200_000 + 1000 * (i + 1));
        }
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments.len(),
            2,
            "resume with creates_segment starts a NEW segment"
        );
        assert_eq!(p.segments[0].takes.len(), 1); // take 1 stays in segment 1
        assert_eq!(p.segments[1].takes.len(), 1); // fresh take in the new segment
        assert!(p.segments[1].takes[0].duration_ms < 5000);
        assert_eq!(p.recording_take_id, Some(p.segments[1].takes[0].id));
    }

    #[test]
    fn live_resume_drops_an_empty_placeholder_take() {
        // pause -> +Take (empty placeholder, no footage yet) -> resume must not leave a 0:00 kept
        // take with an empty frame; the empty take is dropped on resume.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..2u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take 1 has footage
        let seg = lock.read().unwrap().segments[0].id;
        new_take_impl(&lock, seg).unwrap(); // +Take -> empty placeholder take 2 (recording, 0:00)
                                            // (no GOP arrives for take 2 — e.g. capture was paused)
        live_resume(&mut lock.write().unwrap(), false, NOW);
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments[0].takes.len(),
            1,
            "the empty placeholder was dropped, not frozen at 0:00"
        );
        assert!(
            p.segments[0].takes.iter().all(|t| t.duration_ms > 0),
            "no 0:00 take remains"
        );
        assert_eq!(p.recording_take_id, None);
    }

    #[test]
    fn resume_continues_the_same_take_across_a_pause() {
        // Pause/resume continues the recording take: no new take is created, and the resume PTS
        // jump (the pause gap) does not auto-split. Paused footage never got a seq (`server.rs`),
        // so seqs stay contiguous and the take is one range of real footage.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take 1, end pts 3000
        let take1 = lock.read().unwrap().recording_take_id.unwrap();
        // resume: the first GOP after the pause has a big PTS jump (clock ran during pause) but a
        // CONTIGUOUS seq (3 = lastSeq+1, because paused footage got no seq).
        push_gop_resume(&lock, 3, 200_000);
        push_gop(&lock, 4, 201_000);
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments[0].takes.len(),
            1,
            "resume continues the SAME take - no new take"
        );
        assert_eq!(p.recording_take_id, Some(take1));
        assert_eq!(p.segments[0].takes[0].buffer_range.first_gop_index, 0);
        assert_eq!(p.segments[0].takes[0].buffer_range.last_gop_index, 4); // grew contiguously across the pause
        assert!(
            p.segments[0].takes[0].duration_ms < 6000,
            "gap-free duration (5 GOPs), not the 200s pts span"
        );
    }

    #[test]
    fn resume_continue_latch_is_one_shot_a_later_real_drop_still_splits() {
        // The resume latch skips the split for the resume GOP ONLY. A LATER unexpected stream drop
        // (no resume) still auto-splits into a new take.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        push_gop_resume(&lock, 3, 200_000); // resume -> continue (no split)
        push_gop(&lock, 4, 201_000); // normal
        push_gop(&lock, 5, 900_000); // UNEXPECTED drop (+699s, no resume) -> auto-split
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments[0].takes.len(),
            2,
            "a later real drop still splits"
        );
    }

    #[test]
    fn delete_take_removes_it_from_the_segment() {
        // Delete (distinct from Discard, which only marks): the take leaves the segment entirely.
        let lock = project_with(vec![
            take(1, TakeState::Active, vec![]),
            take(2, TakeState::Discarded, vec![]),
        ]);
        let seg_id = lock.read().unwrap().segments[0].id;
        let p = delete_take_impl(&lock, seg_id, 2).unwrap();
        assert_eq!(p.segments[0].takes.len(), 1);
        assert_eq!(p.segments[0].takes[0].id, 1, "the OTHER take survives");
    }

    #[test]
    fn deleting_highest_take_then_recreating_its_numeric_id_gets_a_fresh_owner() {
        let old_owner = TakeOwnershipId::fixture(0x200);
        let new_owner = TakeOwnershipId::fixture(0x201);
        let mut old_take = take(2, TakeState::Discarded, vec![]);
        old_take.take_ownership_id = Some(old_owner.clone());
        let lock = project_with(vec![take(1, TakeState::Active, vec![]), old_take]);
        let segment_id = lock.read().unwrap().segments[0].id;

        delete_take_impl(&lock, segment_id, 2).unwrap();
        let recreated =
            start_new_take_impl_with_ownership(&lock, segment_id, None, || Some(new_owner.clone()))
                .unwrap();
        let take = recreated.segments[0]
            .takes
            .iter()
            .find(|take| take.id == 2)
            .expect("the highest numeric take id is reused");

        assert_eq!(take.take_ownership_id.as_ref(), Some(&new_owner));
        assert_ne!(take.take_ownership_id.as_ref(), Some(&old_owner));
    }

    #[test]
    fn media_growth_preserves_take_owner() {
        let owner = TakeOwnershipId::fixture(0x301);
        let mut project = empty_project();
        let mut growing = take(1, TakeState::Active, vec![]);
        growing.duration_ms = 0;
        growing.buffer_range = BufferRange {
            first_gop_index: 0,
            last_gop_index: 0,
            start_timestamp_ms: 0,
            end_timestamp_ms: 0,
        };
        growing.take_ownership_id = Some(owner.clone());
        project.segments = project_with(vec![growing]).into_inner().unwrap().segments;
        project.recording_segment_id = Some(1);
        project.recording_take_id = Some(1);

        live_extend_take(&mut project, 1, 1, 8, 8_000, 1_000, TEST_SOURCE, NOW).unwrap();

        assert_eq!(
            project.segments[0].takes[0].take_ownership_id.as_ref(),
            Some(&owner)
        );
    }

    #[test]
    fn delete_take_rejects_the_recording_take() {
        // Can't delete the take that's still growing — stop recording / Discard it first.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..2u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let (seg_id, rec_id) = {
            let p = lock.read().unwrap();
            (p.segments[0].id, p.recording_take_id.unwrap())
        };
        assert!(delete_take_impl(&lock, seg_id, rec_id).is_err());
        assert_eq!(
            lock.read().unwrap().segments[0].takes.len(),
            1,
            "the recording take is untouched"
        );
    }

    fn empty_segment(id: u64, order: u32) -> Segment {
        Segment {
            id,
            label: None,
            takes: vec![],
            notes: vec![],
            tags: vec![],
            order,
            created_at: NOW.into(),
            modified_at: NOW.into(),
        }
    }

    #[test]
    fn delete_segment_removes_an_empty_segment() {
        // Delete the takeless segment: it leaves the project, the segment with takes survives,
        // other ids/orders untouched (no renumbering), the project is marked modified.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        lock.write().unwrap().segments.push(empty_segment(2, 2));
        let before = lock.read().unwrap().modified_at.clone();
        let p = delete_segment_impl(&lock, 2).unwrap();
        assert_eq!(p.segments.len(), 1, "the empty segment is gone");
        assert_eq!(p.segments[0].id, 1, "the other segment survives");
        assert_eq!(p.segments[0].takes.len(), 1);
        assert_ne!(p.modified_at, before, "modified_at is updated");
    }

    #[test]
    fn delete_segment_rejects_a_segment_with_takes() {
        // Zero takes is the hard rule (no cascade design exists yet) — error, segment untouched.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        let seg_id = lock.read().unwrap().segments[0].id;
        assert!(delete_segment_impl(&lock, seg_id).is_err());
        assert_eq!(lock.read().unwrap().segments.len(), 1);
        assert_eq!(lock.read().unwrap().segments[0].takes.len(), 1);
    }

    #[test]
    fn delete_segment_rejects_the_recording_anchor_while_recording() {
        // While recording, the anchored segment is where the next GOP lands — deleting it would
        // strand the stream. Even a fresh EMPTY segment anchored by New Segment is refused.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..2u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        create_segment_impl(&lock).unwrap(); // new EMPTY segment, recording re-anchored there
        let new_seg_id = lock.read().unwrap().recording_segment_id.unwrap();
        assert_eq!(lock.read().unwrap().status, ProjectStatus::Recording);
        assert!(
            lock.read()
                .unwrap()
                .segments
                .iter()
                .find(|s| s.id == new_seg_id)
                .unwrap()
                .takes
                .is_empty(),
            "the anchored segment is empty (the refusal is about the anchor, not takes)"
        );
        assert!(delete_segment_impl(&lock, new_seg_id).is_err());
        assert_eq!(lock.read().unwrap().segments.len(), 2);
    }

    #[test]
    fn delete_segment_clears_a_stale_anchor_when_idle() {
        // Not recording: an anchor that pointed at the deleted segment is stale intent — clear it
        // so it can't redirect a later Start Recording into a segment that no longer exists.
        let lock = project_with(vec![]);
        lock.write().unwrap().segments.push(empty_segment(2, 2));
        set_anchor_impl(&lock, 2).unwrap();
        let p = delete_segment_impl(&lock, 2).unwrap();
        assert_eq!(p.segments.len(), 1);
        assert_eq!(p.recording_segment_id, None, "stale anchor cleared");
    }

    #[test]
    fn live_retry_keeps_prior_as_alternative_and_grows_a_new_take() {
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take 1: pts 1000..3000
        let seg_id = lock.read().unwrap().segments[0].id;
        retry_impl(&lock, seg_id).unwrap();
        for i in 3..6u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // should grow take 2, not take 1
        let p = lock.read().unwrap();
        let seg = &p.segments[0];
        assert_eq!(seg.takes.len(), 2);
        // Retry keeps the prior recording take as an Alternative (a backup for Cull/Review),
        // NOT Superseded — and steers capture (recording_take_id) to the fresh take.
        assert_eq!(seg.takes[0].state, TakeState::Alternative);
        assert_eq!(seg.takes[0].buffer_range.end_timestamp_ms, 3000); // frozen
        assert_eq!(seg.takes[1].state, TakeState::Active);
        assert_eq!(p.recording_take_id, Some(seg.takes[1].id));
        assert_eq!(seg.takes[1].buffer_range.start_timestamp_ms, 4000); // anchored on first GOP after retry
        assert_eq!(seg.takes[1].duration_ms, 3000); // fresh take's 3 GOPs, NOT the old one's
    }

    #[test]
    fn live_new_take_keeps_prior_as_a_good_part_and_grows_a_new_take() {
        // +Take = a new PART: the prior take stays kept (Active/Good); capture moves to the new
        // take. A segment becomes a SEQUENCE of good parts (no supersede, no demote).
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take 1
        let seg_id = lock.read().unwrap().segments[0].id;
        new_take_impl(&lock, seg_id).unwrap();
        for i in 3..6u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // grows take 2
        let p = lock.read().unwrap();
        let seg = &p.segments[0];
        assert_eq!(seg.takes.len(), 2);
        assert_eq!(seg.takes[0].state, TakeState::Active); // prior KEPT (a good part)
        assert_eq!(seg.takes[1].state, TakeState::Active);
        assert_eq!(p.recording_take_id, Some(seg.takes[1].id)); // capture steered to the new take
                                                                // two good parts coexist
        assert_eq!(
            seg.takes
                .iter()
                .filter(|t| t.state == TakeState::Active)
                .count(),
            2
        );
    }

    #[test]
    fn live_discard_recording_take_starts_a_fresh_take() {
        // Discarding the take you're RECORDING marks it bad AND stops recording into it — the next
        // GOP starts a fresh take (so "Discard while recording → fresh take").
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take 1 recording, pts 1000..3000
        let (seg_id, rec_id) = {
            let p = lock.read().unwrap();
            (p.segments[0].id, p.recording_take_id.unwrap())
        };
        set_take_state_impl(&lock, seg_id, rec_id, TakeState::Discarded).unwrap();
        assert_eq!(lock.read().unwrap().recording_take_id, None); // stopped recording into it
        for i in 3..6u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // fresh take grows
        let p = lock.read().unwrap();
        let seg = &p.segments[0];
        assert_eq!(seg.takes.len(), 2);
        assert_eq!(seg.takes[0].state, TakeState::Discarded);
        assert_eq!(seg.takes[0].buffer_range.end_timestamp_ms, 3000); // frozen
        assert_eq!(seg.takes[1].state, TakeState::Active);
        assert_eq!(seg.takes[1].buffer_range.start_timestamp_ms, 4000);
        assert_eq!(p.recording_take_id, Some(seg.takes[1].id));
    }

    #[test]
    fn live_new_segment_moves_recording_to_it() {
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        create_segment_impl(&lock).unwrap(); // new (empty) segment at the end
        for i in 3..6u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let p = lock.read().unwrap();
        assert_eq!(p.segments.len(), 2);
        assert_eq!(p.segments[0].takes.len(), 1); // first segment untouched
        let t = &p.segments[1].takes[0]; // recording moved to the new segment
        assert_eq!(t.state, TakeState::Active);
        assert_eq!(t.buffer_range.start_timestamp_ms, 4000);
        assert_eq!(t.duration_ms, 3000); // 3 GOPs (gap-free sum)
    }

    #[test]
    fn live_restart_appends_to_last_segment_by_default() {
        // Default Start Recording (start_recording_new_segment=false): a stop->start adds a NEW TAKE
        // to the existing last segment (a segment is a sequence of takes; New Segment is explicit).
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        start_stream(&lock); // Start Recording again
        for i in 3..6u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments.len(),
            1,
            "default appends to the last segment, no new segment"
        );
        assert_eq!(p.segments[0].takes.len(), 2, "the restart added a new take");
        assert_eq!(p.segments[0].takes[0].buffer_range.end_timestamp_ms, 3000); // first take frozen
        assert_eq!(p.segments[0].takes[1].buffer_range.start_timestamp_ms, 4000);
    }

    #[test]
    fn live_restart_with_new_segment_setting_starts_a_fresh_segment() {
        // start_recording_new_segment=true: each Start Recording opens its OWN segment.
        let lock = RwLock::new(empty_project());
        start_stream_new_seg(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        start_stream_new_seg(&lock);
        for i in 3..6u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let p = lock.read().unwrap();
        assert_eq!(p.segments.len(), 2);
        assert_eq!(p.segments[0].takes[0].buffer_range.end_timestamp_ms, 3000);
        assert_eq!(p.segments[1].takes[0].buffer_range.start_timestamp_ms, 4000);
    }

    #[test]
    fn live_record_into_an_earlier_segment_grows_takes_there() {
        // "Record here" on a NON-last segment: capture should record INTO that segment (a fresh
        // take), not the bottom of the last one — record from where you want.
        let lock = RwLock::new(empty_project());
        start_stream(&lock); // segment 1
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // grows seg1 take
        create_segment_impl(&lock).unwrap(); // segment 2 (now the default target)
        for i in 3..5u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // grows seg2 take
        let seg1 = lock.read().unwrap().segments[0].id;
        record_into_segment_impl(&lock, seg1).unwrap(); // anchor back to seg1 + fresh take
        for i in 5..8u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // should grow the NEW seg1 take
        let p = lock.read().unwrap();
        assert_eq!(p.recording_segment_id, Some(seg1));
        // seg1 now has 2 takes: the original (KEPT as a good part) + the new recording (active,
        // growing). "Record here" no longer supersedes — a segment is a sequence of good parts.
        assert_eq!(p.segments[0].takes.len(), 2);
        assert_eq!(p.segments[0].takes[0].state, TakeState::Active);
        let newest = p.segments[0].takes.last().unwrap();
        assert_eq!(newest.state, TakeState::Active);
        assert_eq!(p.recording_take_id, Some(newest.id)); // capture steered to the new take
        assert!(newest.duration_ms > 0); // it grew
                                         // segment 2 untouched (still just its one take)
        assert_eq!(p.segments[1].takes.len(), 1);
    }

    #[test]
    fn take_boundaries_are_gap_free_no_footage_lost() {
        // Footage-loss invariant: ingest is continuous and takes are pointers over one GOP
        // sequence, so verb boundaries snap to GOP edges. Every GOP must land in exactly one take,
        // and the union of all takes' ranges must cover the pushed sequence with no gaps or overlaps.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let seg1 = lock.read().unwrap().segments[0].id;
        new_take_impl(&lock, seg1).unwrap(); // +Take mid-stream
        for i in 3..5u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        retry_impl(&lock, seg1).unwrap(); // Retry mid-stream
        for i in 5..8u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let p = lock.read().unwrap();
        // collect every take that received footage, ordered by its first GOP
        let mut ranges: Vec<(u64, u64)> = p
            .segments
            .iter()
            .flat_map(|s| &s.takes)
            .filter(|t| t.duration_ms > 0)
            .map(|t| {
                (
                    t.buffer_range.first_gop_index,
                    t.buffer_range.last_gop_index,
                )
            })
            .collect();
        ranges.sort();
        assert_eq!(ranges.first().unwrap().0, 0, "first take starts at GOP 0");
        assert_eq!(
            ranges.last().unwrap().1,
            7,
            "last take ends at the last pushed GOP"
        );
        for w in ranges.windows(2) {
            assert_eq!(
                w[1].0,
                w[0].1 + 1,
                "adjacent takes must be contiguous (no footage gap, no overlap): {:?}",
                ranges
            );
        }
    }

    #[test]
    fn rapid_new_take_clicks_do_not_stack_empty_takes() {
        // Clicking +Take repeatedly before the fresh take has any footage must not stack
        // zero-length kept takes: the verb is idempotent while the recording take is empty.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..2u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let seg1 = lock.read().unwrap().segments[0].id;
        new_take_impl(&lock, seg1).unwrap(); // creates the fresh (empty) take
        let after_first = lock.read().unwrap().segments[0].takes.len();
        new_take_impl(&lock, seg1).unwrap(); // rapid second click — no-op
        new_take_impl(&lock, seg1).unwrap(); // rapid third click — no-op
        retry_impl(&lock, seg1).unwrap(); // retry on the empty take — also a no-op (nothing to scrap)
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments[0].takes.len(),
            after_first,
            "no extra empty takes stacked"
        );
        // nothing got demoted by the no-op retry — the prior finished take stays Good
        assert_eq!(p.segments[0].takes[0].state, TakeState::Active);
        drop(p);
        // footage then grows the ONE fresh take (the first GOP anchors the placeholder's start and
        // already contributes its own span, so duration is non-zero after a single GOP)
        push_gop(&lock, 2, 3000);
        push_gop(&lock, 3, 4000);
        let p = lock.read().unwrap();
        assert!(p.segments[0].takes.last().unwrap().duration_ms > 0);
    }

    #[test]
    fn record_after_take_inserts_between_and_chains() {
        // Take-level anchor: record between two takes; subsequent +Takes chain after the inserted
        // one so consecutive recordings stay in order (... A, C, D, ... B).
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take A grows
        let seg1 = lock.read().unwrap().segments[0].id;
        new_take_impl(&lock, seg1).unwrap();
        for i in 3..6u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take B grows → order [A, B]
        let (a, b) = {
            let p = lock.read().unwrap();
            (p.segments[0].takes[0].id, p.segments[0].takes[1].id)
        };
        record_after_take_impl(&lock, seg1, a).unwrap(); // "record after A"
        for i in 6..9u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // take C grows in the middle
        let c = {
            let p = lock.read().unwrap();
            let ids: Vec<u64> = p.segments[0].takes.iter().map(|t| t.id).collect();
            assert_eq!(ids.len(), 3);
            assert_eq!(ids[0], a, "A first");
            assert_eq!(*ids.last().unwrap(), b, "B still last — C inserted BETWEEN");
            let c = ids[1];
            assert_eq!(p.recording_take_id, Some(c));
            assert!(p.segments[0].takes[1].duration_ms > 0, "C grew in place");
            assert_eq!(p.recording_insert_after, Some(c), "anchor chained to C");
            c
        };
        new_take_impl(&lock, seg1).unwrap(); // +Take chains: D lands after C, before B
        for i in 9..11u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let p = lock.read().unwrap();
        let ids: Vec<u64> = p.segments[0].takes.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), 4);
        assert_eq!(ids[0], a);
        assert_eq!(ids[1], c);
        assert_eq!(*ids.last().unwrap(), b, "B remains the final take");
    }

    #[test]
    fn pre_arm_take_anchor_inserts_on_start() {
        // Pre-arm take-level anchor: anchor after take A while not recording so Start Recording
        // honors it (no new segment) and the first GOP creates the take between A and B.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..2u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let seg1 = lock.read().unwrap().segments[0].id;
        new_take_impl(&lock, seg1).unwrap();
        for i in 2..4u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // [A, B]
        let (a, b) = {
            let p = lock.read().unwrap();
            (p.segments[0].takes[0].id, p.segments[0].takes[1].id)
        };
        {
            // stream stop (mirrors main.rs: disarm + clear anchors)
            let mut p = lock.write().unwrap();
            p.recording_take_id = None;
            p.recording_segment_id = None;
            p.recording_insert_after = None;
            p.status = ProjectStatus::Draft;
        }
        set_anchor_take_impl(&lock, seg1, a).unwrap(); // "new takes land after A"
        let n_segments = lock.read().unwrap().segments.len();
        start_stream(&lock); // honors the anchor — no fresh segment
        assert_eq!(lock.read().unwrap().segments.len(), n_segments);
        push_gop(&lock, 4, 5000);
        push_gop(&lock, 5, 6000);
        let p = lock.read().unwrap();
        let ids: Vec<u64> = p.segments[0].takes.iter().map(|t| t.id).collect();
        assert_eq!(ids.len(), 3);
        assert_eq!(ids[0], a);
        assert_eq!(*ids.last().unwrap(), b, "new take inserted between A and B");
        assert!(p.segments[0].takes[1].duration_ms > 0);
    }

    #[test]
    fn pre_arm_anchor_is_honored_by_start_recording() {
        // Segment anchor: set the anchor while not recording so Start Recording records into the
        // anchored segment instead of creating a new one; the first GOP lands the take there.
        let lock = RwLock::new(empty_project());
        start_stream(&lock); // session 1 → segment 1
        for i in 0..2u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        create_segment_impl(&lock).unwrap(); // segment 2
        for i in 2..4u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        // "stream stop": disarm (mirrors main.rs StreamStopped — anchor also cleared there)
        {
            let mut p = lock.write().unwrap();
            p.recording_take_id = None;
            p.recording_segment_id = None;
            p.status = ProjectStatus::Draft;
        }
        let seg1 = lock.read().unwrap().segments[0].id;
        set_anchor_impl(&lock, seg1).unwrap(); // pre-arm: "new takes land here"
        let n_before = lock.read().unwrap().segments.len();
        start_stream(&lock); // Start Recording — must HONOR the anchor, not add a segment
        assert_eq!(lock.read().unwrap().segments.len(), n_before);
        push_gop(&lock, 4, 5000); // first GOP of the new session
        let p = lock.read().unwrap();
        let newest = p.segments[0].takes.last().unwrap(); // landed in seg1
        assert_eq!(p.recording_take_id, Some(newest.id));
        assert_eq!(p.segments[0].takes.len(), 2); // original + the new recording take
                                                  // Without an anchor, Start Recording appends to the last segment by default;
                                                  // the new-segment setting opts in to creating a new segment.
        let lock2 = RwLock::new(empty_project());
        start_stream(&lock2);
        let n1 = lock2.read().unwrap().segments.len();
        {
            let mut p = lock2.write().unwrap();
            p.recording_take_id = None;
            p.status = ProjectStatus::Draft;
        }
        start_stream(&lock2);
        assert_eq!(lock2.read().unwrap().segments.len(), n1); // appended, no new segment (default)
        start_stream_new_seg(&lock2);
        assert_eq!(lock2.read().unwrap().segments.len(), n1 + 1); // new-segment setting → fresh segment
    }

    #[test]
    fn set_anchor_rejects_unknown_segment() {
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        assert!(set_anchor_impl(&lock, 999).is_err());
    }

    #[test]
    fn live_paused_does_not_grow_the_take_then_resumes() {
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        } // grows to pts 3000
        let before = lock.read().unwrap().segments[0].takes[0].duration_ms;
        // PAUSED GOP: live_apply_gop returns false and leaves the take untouched.
        let changed = live_apply_gop(
            &mut lock.write().unwrap(),
            true,
            3,
            4000,
            1000,
            None,
            false,
            TEST_SOURCE,
            NOW,
        )
        .expect("paused GOP never touches identity");
        assert!(!changed);
        assert_eq!(
            lock.read().unwrap().segments[0].takes[0].duration_ms,
            before
        );
        // RESUME: the same take keeps growing.
        push_gop(&lock, 3, 4000);
        assert!(lock.read().unwrap().segments[0].takes[0].duration_ms > before);
    }

    #[test]
    fn set_take_state_keeps_other_kept_takes() {
        // Corrected model: setting one take's keep-status does NOT demote the others — many Good
        // (Active) takes coexist in a segment (a sequence of good parts).
        let proj = project_with(vec![
            take(1, TakeState::Alternative, vec![]),
            take(2, TakeState::Active, vec![]),
        ]);
        let out = set_take_state_impl(&proj, 1, 1, TakeState::Active).unwrap();
        let takes = &out.segments[0].takes;
        assert_eq!(
            takes.iter().find(|t| t.id == 1).unwrap().state,
            TakeState::Active
        );
        assert_eq!(
            takes.iter().find(|t| t.id == 2).unwrap().state,
            TakeState::Active
        ); // NOT demoted
        assert_eq!(
            takes
                .iter()
                .filter(|t| t.state == TakeState::Active)
                .count(),
            2
        );
    }

    #[test]
    fn add_marker_defaults_to_plain_flag_for_legacy_callers() {
        let proj = project_with(vec![take(2, TakeState::Active, vec![])]);
        let out = add_marker_impl(&proj, 1, 2, 250, "plain".into(), None).unwrap();
        let marker = &out.segments[0].takes[0].markers[0];
        assert_eq!(marker.marker_type, MarkerType::Flag);
        assert!(marker.behavior.is_none());
    }

    #[test]
    fn add_chapter_marker_sets_behavior_atomically_and_round_trips() {
        let proj = project_with(vec![take(2, TakeState::Active, vec![])]);
        let out = add_marker_impl(
            &proj,
            1,
            2,
            750,
            "Chapter 1".into(),
            Some(MarkerBehavior::PromoteToChapter),
        )
        .unwrap();
        let marker = &out.segments[0].takes[0].markers[0];
        assert!(matches!(
            marker.behavior,
            Some(MarkerBehavior::PromoteToChapter)
        ));

        let json = serde_json::to_string(&out).unwrap();
        let restored: Project = serde_json::from_str(&json).unwrap();
        assert!(matches!(
            restored.segments[0].takes[0].markers[0].behavior,
            Some(MarkerBehavior::PromoteToChapter)
        ));
    }

    #[test]
    fn toggle_promote_flips_marker_behavior_both_ways() {
        let proj = project_with(vec![take(2, TakeState::Active, vec![marker(7, false)])]);
        let on = toggle_promote_impl(&proj, 1, 2, 7).unwrap();
        assert!(matches!(
            on.segments[0].takes[0].markers[0].behavior,
            Some(MarkerBehavior::PromoteToChapter)
        ));
        let off = toggle_promote_impl(&proj, 1, 2, 7).unwrap();
        assert!(off.segments[0].takes[0].markers[0].behavior.is_none());
    }

    #[test]
    fn move_take_within_and_across_segments() {
        // Two segments; move seg1's take 2 into seg2 at index 0, then back to seg1's end.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        // make a second segment with its own take
        live_start_segment(&mut lock.write().unwrap(), true, NOW);
        push_gop(&lock, 3, 4000);
        let (seg1, seg2, take1) = {
            let p = lock.read().unwrap();
            (
                p.segments[0].id,
                p.segments[1].id,
                p.segments[0].takes[0].id,
            )
        };
        let out = move_take_to_impl(&lock, seg1, take1, seg2, 0).unwrap();
        assert!(out.segments[0].takes.iter().all(|t| t.id != take1));
        assert_eq!(out.segments[1].takes[0].id, take1);
        assert_eq!(out.segments[1].takes[0].segment_id, seg2);
        // and back, to the end of seg1 (index clamps)
        let back = move_take_to_impl(&lock, seg2, take1, seg1, 99).unwrap();
        assert_eq!(back.segments[0].takes.last().unwrap().id, take1);
    }

    #[test]
    fn moving_take_preserves_take_owner() {
        let owner = TakeOwnershipId::fixture(0x401);
        let lock = RwLock::new(seed_demo_project());
        let (from_segment, take_id, to_segment) = {
            let mut project = lock.write().unwrap();
            let from_segment = project.segments[0].id;
            let take_id = project.segments[0].takes[0].id;
            let to_segment = project.segments[1].id;
            project.segments[0].takes[0].take_ownership_id = Some(owner.clone());
            (from_segment, take_id, to_segment)
        };

        let moved = move_take_to_impl(&lock, from_segment, take_id, to_segment, 0).unwrap();
        let take = moved
            .segments
            .iter()
            .find(|segment| segment.id == to_segment)
            .unwrap()
            .takes
            .iter()
            .find(|take| take.id == take_id)
            .unwrap();
        assert_eq!(take.take_ownership_id.as_ref(), Some(&owner));
    }

    #[test]
    fn move_take_refuses_the_recording_take() {
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        push_gop(&lock, 0, 1000);
        let (seg, rec) = {
            let p = lock.read().unwrap();
            (p.segments[0].id, p.recording_take_id.unwrap())
        };
        assert!(move_take_to_impl(&lock, seg, rec, seg, 0).is_err());
    }

    #[test]
    fn a_note_is_kept_with_its_take_and_undo_takes_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        *app.project.write().unwrap() = project_with(vec![
            take(1, TakeState::Active, vec![]),
            take(2, TakeState::Active, vec![]),
        ])
        .into_inner()
        .unwrap();
        let write = |text: &str| {
            let before = app.project.read().unwrap().clone();
            let done = set_take_note_impl(&app.project, 1, 2, text).unwrap();
            if let Some(done) = done {
                mutated(&app, before, Ok(done)).unwrap();
            }
        };
        let notes = |p: &Project| -> Vec<Vec<String>> {
            let takes = p.segments[0].takes.iter();
            takes
                .map(|t| t.notes.iter().map(|n| n.body.clone()).collect())
                .collect()
        };
        write("  best opening ");
        write("best opening");
        write("best opening, save it");
        assert_eq!(app.undo_stack.lock().unwrap().len(), 2);
        let json = serde_json::to_string(&*app.project.read().unwrap()).unwrap();
        let saved: Project = serde_json::from_str(&json).unwrap();
        assert_eq!(notes(&saved), [vec![], vec!["best opening, save it"]]);
        let undone = undo_impl(&app).unwrap();
        assert_eq!(notes(&undone), [vec![], vec!["best opening"]]);
        write("");
        assert!(notes(&app.project.read().unwrap()).concat().is_empty());
    }

    #[test]
    fn set_marker_label_writes_trimmed_label() {
        let proj = project_with(vec![take(2, TakeState::Active, vec![marker(7, true)])]);
        let out = set_marker_label_impl(&proj, 1, 2, 7, "  Chapter: The Hook  ").unwrap();
        assert_eq!(
            out.segments[0].takes[0].markers[0].label,
            "Chapter: The Hook"
        );
        assert!(set_marker_label_impl(&proj, 1, 2, 999, "x").is_err()); // bad marker
    }

    #[test]
    fn errors_surface_for_missing_entities() {
        let proj = project_with(vec![take(1, TakeState::Active, vec![])]);
        assert!(set_take_state_impl(&proj, 99, 1, TakeState::Active).is_err()); // bad segment
        assert!(toggle_promote_impl(&proj, 1, 1, 999).is_err()); // bad marker
    }

    #[test]
    fn demo_seed_is_well_formed() {
        let p = seed_demo_project();
        assert_eq!(p.segments.len(), 7);
        // exactly one Active take per segment (the one-Active invariant)
        for s in &p.segments {
            assert_eq!(
                s.takes
                    .iter()
                    .filter(|t| t.state == TakeState::Active)
                    .count(),
                1,
                "segment {} must have exactly one Active take",
                s.id
            );
        }
        // two promote-to-chapter markers → 7 chapters (5 segments + 2)
        let promoted = p
            .segments
            .iter()
            .flat_map(|s| &s.takes)
            .flat_map(|t| &t.markers)
            .filter(|m| matches!(m.behavior, Some(MarkerBehavior::PromoteToChapter)))
            .count();
        assert_eq!(promoted, 2);
    }

    #[test]
    fn move_segment_swaps_and_renumbers_order() {
        let p = seed_demo_project();
        let lock = RwLock::new(p);
        // demo order: seg1(Intro), seg2(Hook), … move Intro (id 1) down by 1.
        let out = move_segment_impl(&lock, 1, 1).unwrap();
        assert_eq!(out.segments[0].id, 2); // Hook now first
        assert_eq!(out.segments[1].id, 1); // Intro now second
        assert_eq!(out.segments[0].order, 1); // order renumbered to array index
        assert_eq!(out.segments[1].order, 2);
        // moving the first segment up is a no-op (already at the top after… use a fresh lock)
        let lock2 = RwLock::new(seed_demo_project());
        let same = move_segment_impl(&lock2, 1, -1).unwrap();
        assert_eq!(same.segments[0].id, 1); // unchanged
    }

    #[test]
    fn rename_segment_persists_and_survives_move() {
        // Regression: renames must be persisted on the backend so a subsequent move snapshot does
        // not wipe the custom label back to "Segment N".
        let lock = RwLock::new(seed_demo_project());
        let renamed = rename_segment_impl(&lock, 1, "My Intro").unwrap();
        assert_eq!(
            renamed
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );
        let moved = move_segment_impl(&lock, 1, 1).unwrap();
        assert_eq!(
            moved
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );
        // whitespace clears back to the order-derived display name
        let cleared = rename_segment_impl(&lock, 1, "   ").unwrap();
        assert_eq!(
            cleared.segments.iter().find(|s| s.id == 1).unwrap().label,
            None
        );
    }

    #[test]
    fn get_returns_a_clone_of_current_state() {
        let proj = project_with(vec![take(1, TakeState::Active, vec![])]);
        set_take_state_impl(&proj, 1, 1, TakeState::Discarded).unwrap();
        assert_eq!(
            get_impl(&proj).unwrap().segments[0].takes[0].state,
            TakeState::Discarded
        );
    }

    #[test]
    fn verb_log_appends_parseable_jsonl() {
        // Every structural verb press is recorded (wall + stream time + GOP counter) so per-take
        // trims can be derived later. Two presses produce two parseable lines.
        let dir = std::env::temp_dir().join(format!("rf-verblog-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        log_verb(&app, "new-take", Some(1), None);
        log_verb(&app, "retry", Some(2), Some(7));
        let raw = std::fs::read_to_string(dir.join("autosave").join("verb-log.jsonl")).unwrap();
        let lines: Vec<&str> = raw.lines().collect();
        assert_eq!(lines.len(), 2);
        let v: serde_json::Value = serde_json::from_str(lines[1]).unwrap();
        assert_eq!(v["verb"], "retry");
        assert_eq!(v["segment"], 2);
        assert_eq!(v["take"], 7);
        assert!(v["stream_ms"].is_u64());
        assert!(v["gops_completed"].is_u64());
        assert!(v["wall"].as_str().unwrap().contains('T'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_projects_are_reported_with_plain_reason() {
        let dir = tempfile::tempdir().unwrap();
        let app = crate::AppState::new(dir.path().to_path_buf());
        let ok_id = create_project_impl(&app, "Good").unwrap().id;
        let broken_with_bak = ok_id + 1;
        let broken_rf = project_dir_for(&app.data_dir, broken_with_bak).join(".retakeforge");
        std::fs::create_dir_all(&broken_rf).unwrap();
        std::fs::write(broken_rf.join("project.json"), "{ damaged json").unwrap();
        let mut bak = seed_demo_project();
        bak.id = broken_with_bak;
        bak.name = "Backup copy".into();
        bak.modified_at = "2026-12-29T18:00:00Z".into();
        std::fs::write(
            broken_rf.join("project.json.bak"),
            serde_json::to_string_pretty(&bak).unwrap(),
        )
        .unwrap();

        let broken_no_bak = ok_id + 2;
        let no_bak_rf = project_dir_for(&app.data_dir, broken_no_bak).join(".retakeforge");
        std::fs::create_dir_all(&no_bak_rf).unwrap();
        std::fs::write(no_bak_rf.join("project.json"), "{ damaged json").unwrap();

        let readable = list_projects_impl(&app);
        assert_eq!(readable.len(), 1);
        let unreadable = list_unreadable_projects_impl(&app);
        assert_eq!(unreadable.len(), 2);
        assert_eq!(unreadable[0].id, broken_with_bak);
        assert_eq!(unreadable[0].kind, "damaged");
        assert_eq!(
            unreadable[0].backup_modified_at.as_deref(),
            Some("2026-12-29T18:00:00Z")
        );
        assert_eq!(
            unreadable[0].folder_name,
            format!("project-{broken_with_bak}")
        );
        assert_eq!(unreadable[1].id, broken_no_bak);
        assert_eq!(unreadable[1].backup_modified_at, None);

        // Explicit recovery opens the backup and keeps the damaged file beside it.
        let opened = open_project_backup_impl(&app, broken_with_bak).unwrap();
        assert_eq!(opened.project.name, "Backup copy");
        let kept = opened.damaged_file_name.expect("damaged copy kept");
        assert_eq!(
            std::fs::read_to_string(broken_rf.join(kept)).unwrap(),
            "{ damaged json"
        );
        assert_eq!(list_projects_impl(&app).len(), 2);
        assert_eq!(list_unreadable_projects_impl(&app).len(), 1);
    }

    #[test]
    fn delete_archived_removes_dir_and_guards_paths() {
        // Permanent-delete from the archive: removes the dir, but only a real `project-*` child
        // of the archive root (traversal / non-project names refused; the archive is the trash).
        let dir = std::env::temp_dir().join(format!("rf-arcdel-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let arc = dir.join("archived-projects").join("project-7");
        std::fs::create_dir_all(&arc).unwrap();
        let mut p = seed_demo_project();
        p.id = 7;
        crate::storage::save_project(&arc, &p).unwrap();
        assert_eq!(list_archived_impl(&app).len(), 1);
        // guards reject traversal + non-project names WITHOUT deleting
        assert!(delete_archived_impl(&app, "../secret").is_err());
        assert!(delete_archived_impl(&app, "notaproject").is_err());
        assert!(arc.exists());
        // the real delete erases it from disk
        delete_archived_impl(&app, "project-7").unwrap();
        assert!(!arc.exists());
        assert_eq!(list_archived_impl(&app).len(), 0);
        // deleting again errors (already gone)
        assert!(delete_archived_impl(&app, "project-7").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_restores_prior_state_and_redo_reapplies() {
        // Rename a segment, undo restores the old name, redo re-applies it.
        let dir = std::env::temp_dir().join(format!("rf-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();
        let before = app.project.read().unwrap().clone();
        let renamed = {
            let r = rename_segment_impl(&app.project, 1, "My Intro");
            if r.is_ok() {
                push_undo(&app, before);
            }
            r.unwrap()
        };
        assert_eq!(
            renamed
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );

        let undone = undo_impl(&app).unwrap();
        assert_ne!(
            undone
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );

        let redone = redo_impl(&app).unwrap();
        assert_eq!(
            redone
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_and_redo_preserve_take_owner() {
        let dir = std::env::temp_dir().join(format!("rf-owner-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let owner = TakeOwnershipId::fixture(0x501);
        let mut initial = seed_demo_project();
        initial.segments[0].takes[0].take_ownership_id = Some(owner.clone());
        *app.project.write().unwrap() = initial.clone();
        push_undo(&app, initial);
        rename_segment_impl(&app.project, 1, "Changed").unwrap();

        let undone = undo_impl(&app).unwrap();
        assert_eq!(
            undone.segments[0].takes[0].take_ownership_id.as_ref(),
            Some(&owner)
        );
        let redone = redo_impl(&app).unwrap();
        assert_eq!(
            redone.segments[0].takes[0].take_ownership_id.as_ref(),
            Some(&owner)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn crud_create_open_list_rename_roundtrip() {
        // File-per-project: create two projects, list them, reopen the first, rename the non-open
        // one on disk, and verify autosave targets the open dir.
        let dir = std::env::temp_dir().join(format!("rf-crud-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());

        let a = create_project_impl(&app, "Alpha").unwrap();
        let b = create_project_impl(&app, "Beta").unwrap();
        assert_eq!((a.id, b.id), (1, 2));
        assert_eq!(app.project.read().unwrap().name, "Beta"); // create opens it

        let list = list_projects_impl(&app);
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].name, "Alpha");
        assert_eq!(list[1].name, "Beta");

        let reopened = open_project_impl(&app, 1).unwrap();
        assert_eq!(reopened.name, "Alpha");
        assert_eq!(read_last_project_id(&dir), Some(1));
        // Autosave targets the OPEN project's own file now.
        let renamed = rename_segment_impl(&app.project, 999, "x"); // err path: no autosave
        assert!(renamed.is_err());
        autosave_project(&app);
        let on_disk = crate::storage::load_project(&project_dir_for(&dir, 1)).unwrap();
        assert_eq!(on_disk.name, "Alpha");

        // Rename the NON-open project directly on disk.
        rename_project_file_impl(&app, 2, "Beta Renamed").unwrap();
        let list = list_projects_impl(&app);
        assert_eq!(list[1].name, "Beta Renamed");
        assert_eq!(
            app.project.read().unwrap().name,
            "Alpha",
            "open project untouched"
        );

        // Guard: no create/open while recording.
        app.assignment_started
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(create_project_impl(&app, "C").is_err());
        assert!(open_project_impl(&app, 2).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detached_demo_install_clears_stale_project_directory() {
        let dir = std::env::temp_dir().join(format!("rf-demo-detach-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.current_project_dir.lock().unwrap() = Some(dir.join("projects/project-99"));
        let demo = seed_demo_project();
        install_detached_project(&app, &demo).unwrap();
        assert_eq!(app.project.read().unwrap().id, demo.id);
        assert!(app.current_project_dir.lock().unwrap().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archiving_the_open_project_resets_context_and_history() {
        let dir = std::env::temp_dir().join(format!("rf-archive-open-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let opened = create_project_impl(&app, "Open project").unwrap();
        push_undo(&app, empty_project());
        app.redo_stack
            .lock()
            .unwrap()
            .push(Step::after(empty_project(), None));

        archive_project_impl(&app, opened.id).unwrap();
        assert_eq!(app.project.read().unwrap().id, 0);
        assert!(app.current_project_dir.lock().unwrap().is_none());
        assert!(app.undo_stack.lock().unwrap().is_empty());
        assert!(app.redo_stack.lock().unwrap().is_empty());
        assert!(!project_dir_for(&dir, opened.id).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn archive_restore_and_numeric_project_reuse_keep_owner_bound_status_separate() {
        let dir = std::env::temp_dir().join(format!("rf-owner-archive-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let old_owner = TakeOwnershipId::fixture(0xc01);
        let new_owner = TakeOwnershipId::fixture(0xc02);

        let opened = create_project_impl(&app, "Original").unwrap();
        let mut original = opened;
        original.segments = project_with(vec![take(1, TakeState::Active, vec![])])
            .into_inner()
            .unwrap()
            .segments;
        original.segments[0].takes[0].take_ownership_id = Some(old_owner.clone());
        let original_dir = project_dir_for(&dir, original.id);
        crate::storage::save_project(&original_dir, &original).unwrap();
        *app.project.write().unwrap() = original.clone();
        super::super::transcription::storage::write_owned_transcript_status(
            &original_dir,
            "1",
            &old_owner,
            &super::super::transcription::artifact::TranscriptStatusRecord {
                take_ownership_id: Some(old_owner.clone()),
                generation: 4,
                status: super::super::transcription::artifact::TranscriptStatus::Failed,
                phase: None,
                failure: Some(
                    super::super::transcription::artifact::TranscriptFailureSummary {
                        code: "fixture-failed".into(),
                        message: "fixture".into(),
                    },
                ),
                active_run_id: None,
                artifact_schema_version: None,
            },
        )
        .unwrap();

        archive_project_impl(&app, original.id).unwrap();
        let archive = list_archived_impl(&app)[0].archive.clone();
        let replacement = create_project_impl(&app, "Replacement").unwrap();
        assert_eq!(replacement.id, original.id, "numeric project id is reused");
        let mut replacement = replacement;
        replacement.segments = project_with(vec![take(1, TakeState::Active, vec![])])
            .into_inner()
            .unwrap()
            .segments;
        replacement.segments[0].takes[0].take_ownership_id = Some(new_owner.clone());
        let replacement_dir = project_dir_for(&dir, replacement.id);
        crate::storage::save_project(&replacement_dir, &replacement).unwrap();
        *app.project.write().unwrap() = replacement;
        assert!(
            super::super::transcription::storage::read_owned_transcript_status(
                &replacement_dir,
                "1",
                &new_owner,
            )
            .unwrap()
            .is_none(),
            "the replacement owner cannot inherit the archived status"
        );

        restore_archived_impl(&app, &archive).unwrap();
        let restored_dir = project_dir_for(&dir, 2);
        let restored = crate::storage::load_project(&restored_dir).unwrap();
        assert_eq!(restored.id, 2);
        assert_eq!(
            restored.segments[0].takes[0].take_ownership_id.as_ref(),
            Some(&old_owner)
        );
        let restored_status = super::super::transcription::storage::read_owned_transcript_status(
            &restored_dir,
            "1",
            &old_owner,
        )
        .unwrap()
        .unwrap();
        assert_eq!(restored_status.generation, 4);
        assert_eq!(restored_status.take_ownership_id.as_ref(), Some(&old_owner));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn lifecycle_serializes_two_context_swaps_without_a_split_pair() {
        use std::sync::Arc;
        use tokio::sync::oneshot;

        let lifecycle = Arc::new(ProjectLifecycle::new());
        let pair = Arc::new((RwLock::new(0_u64), std::sync::Mutex::new(0_u64)));
        let (first_mid_tx, first_mid_rx) = oneshot::channel();
        let (release_first_tx, release_first_rx) = oneshot::channel();
        let (second_started_tx, second_started_rx) = oneshot::channel();
        let (second_acquired_tx, mut second_acquired_rx) = oneshot::channel();

        let first_lifecycle = Arc::clone(&lifecycle);
        let first_pair = Arc::clone(&pair);
        let first = tokio::spawn(async move {
            let lock = first_lifecycle.lock_exclusive().await;
            let transition = lock.begin_transition().unwrap();
            *first_pair.0.write().unwrap() = 1;
            first_mid_tx.send(()).unwrap();
            release_first_rx.await.unwrap();
            *first_pair.1.lock().unwrap() = 1;
            drop(transition);
        });
        first_mid_rx.await.unwrap();
        assert!(lifecycle.stable_sequence().is_err());

        let second_lifecycle = Arc::clone(&lifecycle);
        let second_pair = Arc::clone(&pair);
        let second = tokio::spawn(async move {
            second_started_tx.send(()).unwrap();
            let lock = second_lifecycle.lock_exclusive().await;
            second_acquired_tx.send(()).unwrap();
            let transition = lock.begin_transition().unwrap();
            *second_pair.0.write().unwrap() = 2;
            *second_pair.1.lock().unwrap() = 2;
            drop(transition);
        });
        second_started_rx.await.unwrap();
        assert!(second_acquired_rx.try_recv().is_err());
        release_first_tx.send(()).unwrap();
        first.await.unwrap();
        second_acquired_rx.await.unwrap();
        second.await.unwrap();

        assert_eq!(*pair.0.read().unwrap(), 2);
        assert_eq!(*pair.1.lock().unwrap(), 2);
        assert!(lifecycle.stable_sequence().is_ok());
    }

    #[tokio::test]
    async fn delete_and_switch_cannot_cross_apply_coincident_take_ids() {
        use tokio::sync::oneshot;

        let dir = std::env::temp_dir().join(format!("rf-delete-switch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let mut project_a = seed_demo_project();
        project_a.id = 1;
        let mut project_b = seed_demo_project();
        project_b.id = 2;
        crate::storage::save_project(&project_dir_for(&dir, 1), &project_a).unwrap();
        crate::storage::save_project(&project_dir_for(&dir, 2), &project_b).unwrap();
        open_project_impl(&app, 1).unwrap();

        let (delete_ready_tx, delete_ready_rx) = oneshot::channel();
        let (switch_waiting_tx, switch_waiting_rx) = oneshot::channel();
        let (release_delete_tx, release_delete_rx) = oneshot::channel();
        let delete = async {
            let lock = app.project_lifecycle.lock_exclusive().await;
            let project_id = app.project.read().unwrap().id;
            delete_ready_tx.send(()).unwrap();
            release_delete_rx.await.unwrap();
            let transition = lock.begin_transition().unwrap();
            assert_eq!(app.project.read().unwrap().id, project_id);
            delete_take_impl(&app.project, 1, 1).unwrap();
            drop(transition);
        };
        let switch = async {
            delete_ready_rx.await.unwrap();
            switch_waiting_tx.send(()).unwrap();
            let lock = app.project_lifecycle.lock_exclusive().await;
            let transition = lock.begin_transition().unwrap();
            open_project_impl(&app, 2).unwrap();
            drop(transition);
        };
        let release = async {
            switch_waiting_rx.await.unwrap();
            release_delete_tx.send(()).unwrap();
        };
        tokio::join!(delete, switch, release);

        let current = app.project.read().unwrap();
        assert_eq!(current.id, 2);
        assert!(current
            .segments
            .iter()
            .any(|segment| { segment.id == 1 && segment.takes.iter().any(|take| take.id == 1) }));
        drop(current);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn raw_exclusive_directory_work_does_not_mark_context_transitioning() {
        let lifecycle = ProjectLifecycle::new();
        let observed = lifecycle.stable_sequence().unwrap();
        let lock = lifecycle.lock_exclusive().await;
        assert!(lifecycle.is_still_stable(observed));
        drop(lock);
        assert!(lifecycle.is_still_stable(observed));
    }

    #[tokio::test]
    async fn same_project_open_is_a_noop_after_exclusive_ownership() {
        let dir = std::env::temp_dir().join(format!("rf-open-noop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let opened = create_project_impl(&app, "Current").unwrap();
        let expected_dir = app.current_project_dir.lock().unwrap().clone();
        let observed_sequence = app.project_lifecycle.stable_sequence().unwrap();

        let lock = app.project_lifecycle.lock_exclusive().await;
        let again = open_project_impl(&app, opened.id).unwrap();
        assert_eq!(again.id, opened.id);
        assert_eq!(*app.current_project_dir.lock().unwrap(), expected_dir);
        assert!(app.project_lifecycle.is_still_stable(observed_sequence));
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_autosave_migrates_to_first_project_and_boots() {
        // Pre-CRUD slot becomes project-<id> once; a fresh AppState boots into it.
        let dir = std::env::temp_dir().join(format!("rf-migrate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut legacy = seed_demo_project();
        legacy.name = "Legacy session".into();
        crate::storage::save_project(&dir.join("autosave"), &legacy).unwrap();

        let app = crate::AppState::new(dir.clone());
        let dirs = list_project_dirs(&dir);
        assert_eq!(dirs.len(), 1, "exactly one migrated project");
        assert_eq!(app.project.read().unwrap().name, "Legacy session");
        assert!(
            app.current_project_dir.lock().unwrap().is_some(),
            "autosave retargeted"
        );
        // Second boot must NOT migrate again.
        drop(app);
        let _app2 = crate::AppState::new(dir.clone());
        assert_eq!(list_project_dirs(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_project_resets_state_and_archives_the_autosave() {
        // New-project reset must clear the slot, clear undo/redo, and keep the old autosave as a
        // timestamped archive so prior segment and take data never leaks in.
        let dir = std::env::temp_dir().join(format!("rf-newproj-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();
        autosave_project(&app);
        // Simulate a stale opened-project route only after writing the legacy autosave this test
        // expects `new_project_impl` to preserve. The reset must detach both pieces atomically.
        *app.current_project_dir.lock().unwrap() = Some(dir.join("stale-project"));
        push_undo(&app, empty_project());

        let fresh = new_project_impl(&app).unwrap();
        assert!(fresh.segments.is_empty());
        assert!(app.project.read().unwrap().segments.is_empty());
        assert!(app.current_project_dir.lock().unwrap().is_none());
        assert_eq!(app.undo_stack.lock().unwrap().len(), 0);
        let rf = dir.join("autosave").join(".retakeforge");
        let archived = std::fs::read_dir(&rf)
            .unwrap()
            .flatten()
            .filter(|e| {
                e.file_name()
                    .to_string_lossy()
                    .starts_with("project-archived-")
            })
            .count();
        assert_eq!(archived, 1, "prior autosave must be archived, not lost");
        // Refused while recording.
        app.assignment_started
            .store(true, std::sync::atomic::Ordering::SeqCst);
        assert!(new_project_impl(&app).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn undo_on_empty_stack_is_a_benign_noop() {
        let dir = std::env::temp_dir().join(format!("rf-undo-noop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();
        let current = app.project.read().unwrap().clone();
        let after = undo_impl(&app).unwrap();
        assert_eq!(
            serde_json::to_string(&current).unwrap(),
            serde_json::to_string(&after).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Undo during recording must still revert pure metadata mutations (such as a segment rename)
    /// that do not touch `recording_take_id` or the recording take's footage.
    #[test]
    fn undo_restores_a_segment_rename_made_while_still_recording() {
        let dir = std::env::temp_dir().join(format!("rf-undo-rename-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();
        // Arm recording the way project_start_recording would: assignment_started + a real
        // recording_take_id pointing at an existing take (the realistic invariant — the two
        // always travel together in practice).
        app.project.write().unwrap().recording_take_id = Some(2); // take 2, segment 1, Active
        app.assignment_started
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let before = app.project.read().unwrap().clone();
        let renamed = {
            let r = rename_segment_impl(&app.project, 1, "My Intro");
            if r.is_ok() {
                push_undo(&app, before);
            }
            r.unwrap()
        };
        assert_eq!(
            renamed
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );

        // Undo WHILE STILL RECORDING must actually revert the label (was silently swallowed).
        let undone = undo_impl(&app).unwrap();
        assert_ne!(
            undone
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );
        assert_eq!(
            app.undo_stack.lock().unwrap().len(),
            0,
            "a successful undo consumes its entry"
        );

        let redone = redo_impl(&app).unwrap();
        assert_eq!(
            redone
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The reason ANY guard exists: per-GOP growth mutates the recording take directly and never
    /// pushes an undo snapshot, so a naive full-snapshot undo mid-recording would roll the
    /// currently-growing take's footage back to whatever it looked like at push-time. Prove the
    /// carry-forward actually protects that even while an unrelated metadata undo proceeds.
    #[test]
    fn undo_never_regresses_the_live_recording_takes_footage() {
        let dir = std::env::temp_dir().join(format!("rf-undo-noregress-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();
        app.project.write().unwrap().recording_take_id = Some(2);
        app.assignment_started
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let before = app.project.read().unwrap().clone();
        assert_eq!(
            before.segments[0]
                .takes
                .iter()
                .find(|t| t.id == 2)
                .unwrap()
                .duration_ms,
            47_000
        );
        rename_segment_impl(&app.project, 1, "My Intro").unwrap();
        push_undo(&app, before);

        // GOPs keep arriving in the background (mirrors live_apply_gop, which mutates the
        // recording take directly, NOT through `mutated`/push_undo): take 2 grows to 90s.
        {
            let mut p = app.project.write().unwrap();
            let t = p.segments[0].takes.iter_mut().find(|t| t.id == 2).unwrap();
            t.duration_ms = 90_000;
            t.buffer_range.end_timestamp_ms = 90_000;
        }

        let undone = undo_impl(&app).unwrap();
        assert_ne!(
            undone
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );
        let t2 = undone.segments[0].takes.iter().find(|t| t.id == 2).unwrap();
        assert_eq!(
            t2.duration_ms, 90_000,
            "undo must never regress the currently-recording take's footage"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A verb that MOVES `recording_take_id` itself (+Take/Retry/New-segment style: a fresh take
    /// becomes the recording target) genuinely can't be undone safely while still recording — the
    /// take the snapshot would restore control to isn't the one currently growing. This must now
    /// be a LOUD, caller-visible error (was a silent no-op before), and must not consume the
    /// stack entry so it becomes undoable once recording stops.
    #[test]
    fn undo_refuses_a_structural_change_to_the_recording_pointer_with_a_loud_error() {
        let dir = std::env::temp_dir().join(format!("rf-undo-structural-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();

        let before = {
            let mut p = app.project.write().unwrap();
            p.recording_take_id = Some(2);
            p.clone()
        };
        // Simulate a +Take-style verb: a brand-new take becomes the recording target.
        {
            let mut p = app.project.write().unwrap();
            let mut new_take = p.segments[0].takes[0].clone();
            new_take.id = 999;
            new_take.duration_ms = 0;
            new_take.take_ownership_id = best_effort_take_ownership_id();
            p.segments[0].takes.push(new_take);
            p.recording_take_id = Some(999);
        }
        push_undo(&app, before);
        app.assignment_started
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let err = undo_impl(&app).unwrap_err();
        assert!(
            err.contains("recording"),
            "must be a descriptive error, not a silent no-op: {err}"
        );
        assert_eq!(
            app.undo_stack.lock().unwrap().len(),
            1,
            "a refused undo must not consume the stack"
        );

        // Once recording stops, the same entry undoes cleanly.
        app.assignment_started
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let undone = undo_impl(&app).unwrap();
        assert!(undone.segments[0].takes.iter().all(|t| t.id != 999));
        assert_eq!(
            undone.recording_take_id, None,
            "nothing is being recorded, whatever the snapshot said"
        );
        assert_eq!(app.undo_stack.lock().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Verify that `history::Step::restore` splices only per-GOP growth fields rather than
    /// overwriting the whole take, so undoing a marker added to the recording take takes effect
    /// while live footage growth is still preserved.
    #[test]
    fn undo_restores_a_marker_added_to_the_recording_take_and_still_preserves_growth() {
        let dir = std::env::temp_dir().join(format!("rf-undo-marker-rec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();
        app.project.write().unwrap().recording_take_id = Some(2);
        app.assignment_started
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let before = app.project.read().unwrap().clone();
        let before_marker_count = before.segments[0]
            .takes
            .iter()
            .find(|t| t.id == 2)
            .unwrap()
            .markers
            .len();
        add_marker_impl(&app.project, 1, 2, 5_000, "oops".into(), None).unwrap();
        push_undo(&app, before);

        // Footage keeps growing in the background (mirrors live_apply_gop).
        {
            let mut p = app.project.write().unwrap();
            let t = p.segments[0].takes.iter_mut().find(|t| t.id == 2).unwrap();
            t.duration_ms = 90_000;
            t.buffer_range.end_timestamp_ms = 90_000;
        }

        let undone = undo_impl(&app).unwrap();
        let t2 = undone.segments[0].takes.iter().find(|t| t.id == 2).unwrap();
        assert_eq!(
            t2.markers.len(),
            before_marker_count,
            "the marker-add must be undone, not clobbered back in by the live splice"
        );
        assert!(!t2.markers.iter().any(|m| m.label == "oops"));
        assert_eq!(
            t2.duration_ms, 90_000,
            "recording growth must still be preserved"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Redo-side mirror of
    /// `undo_refuses_a_structural_change_to_the_recording_pointer_with_a_loud_error`: a redo target
    /// whose recording take does not exist in the snapshot being reapplied must be refused loudly
    /// without consuming the redo stack.
    #[test]
    fn redo_refuses_a_structural_change_to_the_recording_pointer_with_a_loud_error() {
        let dir = std::env::temp_dir().join(format!("rf-redo-structural-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();
        app.project.write().unwrap().recording_take_id = Some(2);

        // A metadata rename, undone (now sitting on the redo stack).
        let before = app.project.read().unwrap().clone();
        rename_segment_impl(&app.project, 1, "My Intro").unwrap();
        push_undo(&app, before);
        let _ = undo_impl(&app).unwrap();
        assert_eq!(app.redo_stack.lock().unwrap().len(), 1);

        // Now the take the CURRENT recording_take_id points at doesn't exist in the redo target's
        // snapshot at all (a fresh take, created after that snapshot was captured) — the
        // realistic shape of a redo-time refusal.
        {
            let mut p = app.project.write().unwrap();
            let mut new_take = p.segments[0].takes[0].clone();
            new_take.id = 999;
            new_take.duration_ms = 0;
            new_take.take_ownership_id = best_effort_take_ownership_id();
            p.segments[0].takes.push(new_take);
            p.recording_take_id = Some(999);
        }
        app.assignment_started
            .store(true, std::sync::atomic::Ordering::SeqCst);

        let err = redo_impl(&app).unwrap_err();
        assert!(
            err.contains("recording"),
            "must be a loud, descriptive error, not a silent no-op: {err}"
        );
        assert_eq!(
            app.redo_stack.lock().unwrap().len(),
            1,
            "a refused redo must not consume the stack"
        );

        // Once recording stops, the same entry redoes cleanly.
        app.assignment_started
            .store(false, std::sync::atomic::Ordering::SeqCst);
        let redone = redo_impl(&app).unwrap();
        assert_eq!(
            redone
                .segments
                .iter()
                .find(|s| s.id == 1)
                .unwrap()
                .label
                .as_deref(),
            Some("My Intro")
        );
        assert_eq!(app.redo_stack.lock().unwrap().len(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Regression test for the lock-order invariant between `undo_impl` and `redo_impl`: both must
    /// acquire `(undo_stack, redo_stack, project)` in the same global order so concurrent Cmd+Z
    /// and Cmd+Shift+Z invocations on a multi-thread runtime cannot AB-BA deadlock. Runs many
    /// concurrent calls through the real API under a timeout.
    #[test]
    fn undo_and_redo_do_not_deadlock_under_concurrent_contention() {
        use std::sync::mpsc::channel;
        use std::sync::{Arc, Barrier};
        use std::thread;
        use std::time::Duration;

        let dir = std::env::temp_dir().join(format!("rf-undo-deadlock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = Arc::new(crate::AppState::new(dir.clone()));
        *app.project.write().unwrap() = seed_demo_project();
        for _ in 0..5 {
            push_undo(app.as_ref(), empty_project());
        }
        if let Ok(mut r) = app.redo_stack.lock() {
            for _ in 0..5 {
                r.push(Step::after(empty_project(), None));
            }
        }

        let barrier = Arc::new(Barrier::new(4));
        let (done_tx, done_rx) = channel::<()>();
        let mut handles = Vec::new();
        for i in 0..4 {
            let app = Arc::clone(&app);
            let barrier = Arc::clone(&barrier);
            let done_tx = done_tx.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                for _ in 0..25 {
                    if i % 2 == 0 {
                        let _ = undo_impl(&app);
                    } else {
                        let _ = redo_impl(&app);
                    }
                }
                let _ = done_tx.send(());
            }));
        }
        drop(done_tx);
        for _ in 0..4 {
            assert!(
                done_rx.recv_timeout(Duration::from_secs(10)).is_ok(),
                "concurrent undo/redo hung — deadlock regression"
            );
        }
        for h in handles {
            h.join().unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_mutation_clears_the_redo_branch_and_stack_is_capped() {
        let dir = std::env::temp_dir().join(format!("rf-undo-cap-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        *app.project.write().unwrap() = seed_demo_project();
        // Build a redo entry, then a fresh mutation must clear it.
        push_undo(&app, empty_project());
        undo_impl(&app).unwrap();
        assert_eq!(app.redo_stack.lock().unwrap().len(), 1);
        push_undo(&app, empty_project()); // a new user verb
        assert_eq!(
            app.redo_stack.lock().unwrap().len(),
            0,
            "new mutation must invalidate redo"
        );
        // Cap: pushing far past the cap keeps the stack bounded.
        for _ in 0..200 {
            push_undo(&app, empty_project());
        }
        assert!(app.undo_stack.lock().unwrap().len() <= 50);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn restored_project_normalizes_transient_recording_state() {
        // Restore-on-launch: the previous run's stream/buffer/spool are gone, so a restored
        // project must not claim anything is recording or anchor into thin air.
        let mut p = empty_project();
        p.status = ProjectStatus::Recording;
        p.recording_take_id = Some(3);
        p.recording_segment_id = Some(1);
        p.recording_insert_after = Some(2);
        normalize_restored_project(&mut p);
        assert!(p.recording_take_id.is_none());
        assert!(p.recording_segment_id.is_none());
        assert!(p.recording_insert_after.is_none());
        assert!(matches!(p.status, ProjectStatus::Draft));
    }

    #[test]
    fn ownership_normalization_persists_complete_candidate_before_installing_it() {
        let mut project = project_with(vec![
            take(1, TakeState::Active, vec![]),
            take(2, TakeState::Alternative, vec![]),
        ])
        .into_inner()
        .unwrap();
        for take in &mut project.segments[0].takes {
            take.take_ownership_id = None;
        }
        let original = serde_json::to_string(&project).unwrap();
        let persisted = std::sync::Mutex::new(None::<Project>);
        let mut next = 0x600_u128;

        let changed = normalize_take_ownership_ids_with(
            &mut project,
            || {
                next += 1;
                Ok(TakeOwnershipId::fixture(next))
            },
            |candidate| {
                assert!(candidate.segments[0]
                    .takes
                    .iter()
                    .all(|take| take.take_ownership_id.is_some()));
                *persisted.lock().unwrap() = Some(candidate.clone());
                Ok(())
            },
        )
        .unwrap();

        assert!(changed);
        assert_ne!(serde_json::to_string(&project).unwrap(), original);
        assert_eq!(
            serde_json::to_string(persisted.lock().unwrap().as_ref().unwrap()).unwrap(),
            serde_json::to_string(&project).unwrap()
        );
    }

    #[test]
    fn ownership_normalization_entropy_failure_leaves_project_unchanged_and_skips_save() {
        let mut project = project_with(vec![take(1, TakeState::Active, vec![])])
            .into_inner()
            .unwrap();
        project.segments[0].takes[0].take_ownership_id = None;
        let original = serde_json::to_string(&project).unwrap();
        let persistence_called = std::cell::Cell::new(false);

        let error = normalize_take_ownership_ids_with(
            &mut project,
            || Err("entropy unavailable".into()),
            |_| {
                persistence_called.set(true);
                Ok(())
            },
        )
        .unwrap_err();

        assert_eq!(error, "entropy unavailable");
        assert!(!persistence_called.get());
        assert_eq!(serde_json::to_string(&project).unwrap(), original);
    }

    #[test]
    fn ownership_normalization_save_failure_leaves_project_unchanged() {
        let mut project = project_with(vec![
            take(1, TakeState::Active, vec![]),
            take(2, TakeState::Alternative, vec![]),
        ])
        .into_inner()
        .unwrap();
        project.segments[0].takes[0].take_ownership_id = None;
        project.segments[0].takes[1].take_ownership_id = None;
        let original = serde_json::to_string(&project).unwrap();
        let mut next = 0x700_u128;

        let error = normalize_take_ownership_ids_with(
            &mut project,
            || {
                next += 1;
                Ok(TakeOwnershipId::fixture(next))
            },
            |_| Err("save refused".into()),
        )
        .unwrap_err();

        assert_eq!(error, "save refused");
        assert_eq!(serde_json::to_string(&project).unwrap(), original);
    }

    #[test]
    fn duplicate_existing_take_owners_fail_before_mint_or_save() {
        let owner = TakeOwnershipId::fixture(0x801);
        let mut project = project_with(vec![
            take(1, TakeState::Active, vec![]),
            take(2, TakeState::Alternative, vec![]),
        ])
        .into_inner()
        .unwrap();
        for take in &mut project.segments[0].takes {
            take.take_ownership_id = Some(owner.clone());
        }
        let original = serde_json::to_string(&project).unwrap();
        let mint_called = std::cell::Cell::new(false);
        let persistence_called = std::cell::Cell::new(false);

        let error = normalize_take_ownership_ids_with(
            &mut project,
            || {
                mint_called.set(true);
                Ok(TakeOwnershipId::fixture(0x802))
            },
            |_| {
                persistence_called.set(true);
                Ok(())
            },
        )
        .unwrap_err();

        assert_eq!(error, "duplicate take ownership identity in project");
        assert!(!mint_called.get());
        assert!(!persistence_called.get());
        assert_eq!(serde_json::to_string(&project).unwrap(), original);
    }

    #[test]
    fn reopening_a_project_preserves_take_owner() {
        let dir = std::env::temp_dir().join(format!("rf-owner-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let app = crate::AppState::new(dir.clone());
        let owner = TakeOwnershipId::fixture(0x901);
        let mut project = project_with(vec![take(1, TakeState::Active, vec![])])
            .into_inner()
            .unwrap();
        project.id = 9;
        project.segments[0].takes[0].take_ownership_id = Some(owner.clone());
        crate::storage::save_project(&project_dir_for(&dir, 9), &project).unwrap();

        let reopened = open_project_impl(&app, 9).unwrap();

        assert_eq!(
            reopened.segments[0].takes[0].take_ownership_id.as_ref(),
            Some(&owner)
        );
        let persisted = crate::storage::load_project(&project_dir_for(&dir, 9)).unwrap();
        assert_eq!(
            persisted.segments[0].takes[0].take_ownership_id.as_ref(),
            Some(&owner)
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn move_segment_to_places_at_index_and_renumbers() {
        // Drag-to-move: drop position is an explicit index; orders renumber 1..n.
        let lock = RwLock::new(seed_demo_project());
        let ids: Vec<u64> = lock.read().unwrap().segments.iter().map(|s| s.id).collect();
        assert!(
            ids.len() >= 3,
            "demo project needs 3+ segments for this test"
        );
        // Move the LAST segment to the front.
        let last = *ids.last().unwrap();
        let p = move_segment_to_impl(&lock, last, 0).unwrap();
        assert_eq!(p.segments[0].id, last);
        assert_eq!(p.segments[0].order, 1);
        assert_eq!(p.segments[1].id, ids[0]);
        // Out-of-range index clamps to the end; same position is a no-op.
        let p = move_segment_to_impl(&lock, last, 999).unwrap();
        assert_eq!(p.segments.last().unwrap().id, last);
        let before = serde_json::to_string(&p).unwrap();
        let p2 = move_segment_to_impl(&lock, last, p.segments.len() - 1).unwrap();
        assert_eq!(before, serde_json::to_string(&p2).unwrap());
    }

    #[test]
    fn restore_prunes_zero_duration_placeholder_takes() {
        // A 0:00 placeholder saved before empty-take cleanup existed is dropped on restore while
        // real takes survive.
        let mut p = project_with(vec![take(1, TakeState::Active, vec![])]);
        {
            let mut guard = p.write().unwrap();
            let mut empty = guard.segments[0].takes[0].clone();
            empty.id = 99;
            empty.duration_ms = 0;
            guard.segments[0].takes.push(empty);
        }
        let mut proj = p.read().unwrap().clone();
        assert_eq!(proj.segments[0].takes.len(), 2);
        normalize_restored_project(&mut proj);
        assert_eq!(proj.segments[0].takes.len(), 1, "0:00 placeholder pruned");
        assert_eq!(proj.segments[0].takes[0].id, 1, "real take survives");
    }

    // Shift-left press stamping

    #[test]
    fn stamp_press_boundary_stamps_the_immediate_successor_and_the_demoted_prior() {
        // Retry: the successor take is created as a placeholder WITHIN the same mutation, so
        // stamping should apply directly (no pending latch needed).
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        {
            let mut g = lock.write().unwrap();
            g.recording_take_id = Some(1);
        }
        let before = lock.read().unwrap().clone();
        let after_result = retry_impl(&lock, 1).unwrap();
        let mut after = after_result;
        stamp_press_boundary(&before, &mut after, Some(3400));
        let demoted = after.segments[0].takes.iter().find(|t| t.id == 1).unwrap();
        assert_eq!(demoted.state, TakeState::Alternative);
        assert_eq!(demoted.press_ended_ms, Some(3400));
        let successor_id = after
            .recording_take_id
            .expect("retry starts a new recording take");
        let successor = after.segments[0]
            .takes
            .iter()
            .find(|t| t.id == successor_id)
            .unwrap();
        assert_eq!(successor.press_started_ms, Some(3400));
    }

    #[test]
    fn stamp_press_boundary_arms_the_pending_latch_when_nothing_recreated_yet() {
        // Discarding the running take ends it, but the NEXT GOP -- not this mutation -- creates the
        // successor take, so the press must land in the latch.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        {
            let mut g = lock.write().unwrap();
            g.recording_take_id = Some(1);
        }
        let before = lock.read().unwrap().clone();
        let mut after = set_take_state_impl(&lock, 1, 1, TakeState::Discarded).unwrap();
        assert_eq!(
            after.recording_take_id, None,
            "a discard clears the recording pointer"
        );
        stamp_press_boundary(&before, &mut after, Some(9000));
        assert_eq!(after.segments[0].takes[0].press_ended_ms, Some(9000));
        assert_eq!(after.pending_press_started_ms, Some(9000));
    }

    #[test]
    fn stamp_press_boundary_is_a_noop_when_the_verb_did_nothing() {
        // Idempotent-no-op guard in start_new_take_impl (rapid clicks on a still-empty take):
        // recording_take_id is unchanged, so nothing should be stamped.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        {
            let mut g = lock.write().unwrap();
            g.recording_take_id = Some(1);
            g.segments[0].takes[0].duration_ms = 0; // still empty -> idempotent branch
        }
        let before = lock.read().unwrap().clone();
        let mut after = new_take_impl(&lock, 1).unwrap();
        assert_eq!(
            before.recording_take_id, after.recording_take_id,
            "no-op: same take"
        );
        stamp_press_boundary(&before, &mut after, Some(5000));
        assert_eq!(after.segments[0].takes[0].press_started_ms, None);
        assert_eq!(after.segments[0].takes[0].press_ended_ms, None);
        assert_eq!(after.pending_press_started_ms, None);
    }

    #[test]
    fn stamp_press_boundary_is_a_noop_without_a_press_timestamp() {
        // No stream data yet (`press_stream_ms` returns None) -- must not fabricate a boundary.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        {
            lock.write().unwrap().recording_take_id = Some(1);
        }
        let before = lock.read().unwrap().clone();
        let mut after = set_take_state_impl(&lock, 1, 1, TakeState::Discarded).unwrap();
        stamp_press_boundary(&before, &mut after, None);
        assert_eq!(after.segments[0].takes[0].press_ended_ms, None);
        assert_eq!(after.pending_press_started_ms, None);
    }

    #[test]
    fn live_ensure_recording_take_consumes_the_pending_latch_for_a_lazily_created_take() {
        // Mirrors Start-recording / New-segment: the latch is armed BEFORE any take exists;
        // the first GOP creates the take and must consume + apply the latch exactly once.
        let lock = RwLock::new(empty_project());
        start_stream(&lock); // live_start_segment: recording_take_id stays None (lazy creation)
        {
            lock.write().unwrap().pending_press_started_ms = Some(4242);
        }
        push_gop(&lock, 0, 1000);
        let p = lock.read().unwrap();
        assert_eq!(p.pending_press_started_ms, None, "one-shot: consumed");
        let t = &p.segments[0].takes[0];
        assert_eq!(t.press_started_ms, Some(4242));
    }

    #[test]
    fn live_ensure_recording_take_reuse_path_never_touches_an_unrelated_pending_latch() {
        // The early-return "reuse the existing recording take" branch must NOT consume a latch
        // armed by some later, unrelated verb -- it belongs to whichever take gets created next.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        push_gop(&lock, 0, 1000); // creates + grows take 1 (no latch armed yet)
        {
            lock.write().unwrap().pending_press_started_ms = Some(9999);
        }
        push_gop(&lock, 1, 2000); // reuse path -- same take, must leave the latch alone
        let p = lock.read().unwrap();
        assert_eq!(p.segments[0].takes[0].press_started_ms, None);
        assert_eq!(p.pending_press_started_ms, Some(9999));
    }

    #[test]
    fn normalize_restored_project_clears_the_pending_press_latch() {
        // A relaunch mid-"armed but no GOP yet" must not let a stale latch mis-stamp the next
        // session's first take.
        let mut p = empty_project();
        p.pending_press_started_ms = Some(123);
        normalize_restored_project(&mut p);
        assert_eq!(p.pending_press_started_ms, None);
    }

    // Unified marker execution: execute_marker_behavior_impl dispatch

    #[test]
    fn execute_marker_none_is_a_pure_noop() {
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        let before_json = serde_json::to_string(&get_impl(&lock).unwrap()).unwrap();
        let after = execute_marker_behavior_impl(&lock, 1, 1, None, &MarkerBehavior::None).unwrap();
        assert_eq!(
            before_json,
            serde_json::to_string(&after).unwrap(),
            "None dispatches to a pure clone"
        );
    }

    #[test]
    fn execute_marker_retry_take_demotes_prior_and_stamps_via_the_boundary_helper() {
        // RetryTake dispatches to retry_impl (same as the project_retry command / ActionBar
        // button): the prior recording take is demoted to Alternative, a fresh take starts, and
        // the shift-left press boundary stamps both sides identically to a direct retry.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        {
            lock.write().unwrap().recording_take_id = Some(1);
        }
        let before = lock.read().unwrap().clone();
        let behavior = MarkerBehavior::RetryTake {
            rewind_to_marker: 999,
        }; // ignored today (doc'd)
        let mut after = execute_marker_behavior_impl(&lock, 1, 1, None, &behavior).unwrap();
        let demoted = after.segments[0].takes.iter().find(|t| t.id == 1).unwrap();
        assert_eq!(
            demoted.state,
            TakeState::Alternative,
            "RetryTake demotes the prior take"
        );
        let successor_id = after
            .recording_take_id
            .expect("a fresh recording take started");
        assert_ne!(successor_id, 1);

        stamp_press_boundary(&before, &mut after, Some(3400));
        let demoted = after.segments[0].takes.iter().find(|t| t.id == 1).unwrap();
        assert_eq!(demoted.press_ended_ms, Some(3400));
        let successor = after.segments[0]
            .takes
            .iter()
            .find(|t| t.id == successor_id)
            .unwrap();
        assert_eq!(successor.press_started_ms, Some(3400));
    }

    #[test]
    fn execute_marker_new_take_keeps_the_prior_take_good_no_demote() {
        // +Take = a new PART, not a retry — the prior take must stay Active/Good.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        {
            lock.write().unwrap().recording_take_id = Some(1);
        }
        let after =
            execute_marker_behavior_impl(&lock, 1, 1, None, &MarkerBehavior::NewTake).unwrap();
        let prior = after.segments[0].takes.iter().find(|t| t.id == 1).unwrap();
        assert_eq!(
            prior.state,
            TakeState::Active,
            "NewTake does not demote the prior take"
        );
        assert_eq!(after.segments[0].takes.len(), 2);
        assert_ne!(after.recording_take_id, Some(1));
    }

    #[test]
    fn execute_marker_set_take_state_dispatches_to_the_shared_impl() {
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        let behavior = MarkerBehavior::SetTakeState {
            state: TakeState::Discarded,
        };
        let after = execute_marker_behavior_impl(&lock, 1, 1, None, &behavior).unwrap();
        assert_eq!(after.segments[0].takes[0].state, TakeState::Discarded);
    }

    #[test]
    fn execute_marker_label_segment_dispatches_to_rename_segment_impl() {
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        let behavior = MarkerBehavior::LabelSegment {
            label: "Chapter 1".into(),
        };
        let after = execute_marker_behavior_impl(&lock, 1, 1, None, &behavior).unwrap();
        assert_eq!(after.segments[0].label.as_deref(), Some("Chapter 1"));
    }

    #[test]
    fn execute_marker_label_segment_empty_label_clears_it() {
        // Mirrors rename_segment_impl's own contract (blank clears back to order-derived name) —
        // dispatch doesn't paper over that with its own trimming logic.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        let behavior = MarkerBehavior::LabelSegment {
            label: "   ".into(),
        };
        let after = execute_marker_behavior_impl(&lock, 1, 1, None, &behavior).unwrap();
        assert_eq!(after.segments[0].label, None);
    }

    #[test]
    fn execute_marker_create_segment_after_appends_and_new_segment_becomes_the_recording_target() {
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        let behavior = MarkerBehavior::CreateSegment {
            insert_at: InsertAt::After,
        };
        let after = execute_marker_behavior_impl(&lock, 1, 1, None, &behavior).unwrap();
        assert_eq!(after.segments.len(), 2);
        assert_eq!(
            after.segments[0].id, 1,
            "After on the last/only segment is already at the bottom"
        );
        assert_eq!(after.segments[1].id, 2);
        assert_eq!(
            after.recording_segment_id,
            Some(2),
            "create_segment_impl anchors recording on the new segment"
        );
    }

    #[test]
    fn execute_marker_create_segment_before_repositions_ahead_of_the_firing_segment() {
        // Two existing segments; firing CreateSegment{Before} from segment 2 must land the NEW
        // segment immediately ahead of segment 2 (index 1), not appended at the project's bottom.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        create_segment_impl(&lock).unwrap(); // segment 2 now exists (appended)
        let behavior = MarkerBehavior::CreateSegment {
            insert_at: InsertAt::Before,
        };
        let after = execute_marker_behavior_impl(&lock, 2, 1, None, &behavior).unwrap();
        assert_eq!(after.segments.len(), 3);
        let ids: Vec<u64> = after.segments.iter().map(|s| s.id).collect();
        let new_id = 3; // next_segment_id after 1,2
        let pos_new = ids.iter().position(|&id| id == new_id).unwrap();
        let pos_2 = ids.iter().position(|&id| id == 2).unwrap();
        assert_eq!(
            pos_new + 1,
            pos_2,
            "the new segment sits directly BEFORE segment 2"
        );
    }

    #[test]
    fn execute_marker_promote_to_chapter_without_marker_id_is_a_documented_noop() {
        let lock = project_with(vec![take(1, TakeState::Active, vec![marker(50, false)])]);
        let before_json = serde_json::to_string(&get_impl(&lock).unwrap()).unwrap();
        let after =
            execute_marker_behavior_impl(&lock, 1, 1, None, &MarkerBehavior::PromoteToChapter)
                .unwrap();
        assert_eq!(
            before_json,
            serde_json::to_string(&after).unwrap(),
            "no marker_id -> no-op"
        );
    }

    #[test]
    fn execute_marker_promote_to_chapter_with_marker_id_toggles_via_toggle_promote_impl() {
        // marker()'s fixture hardcodes `take_id: 2` on the Marker struct itself (unused by
        // `toggle_promote_impl`'s lookup, which is positional via segment/take/marker ids) — the
        // marker actually lives in take 1's `markers` vec here, so take_id=1 is the real context.
        let lock = project_with(vec![take(1, TakeState::Active, vec![marker(50, false)])]);
        let after =
            execute_marker_behavior_impl(&lock, 1, 1, Some(50), &MarkerBehavior::PromoteToChapter)
                .unwrap();
        let m = after.segments[0]
            .takes
            .iter()
            .find(|t| t.id == 1)
            .unwrap()
            .markers
            .iter()
            .find(|m| m.id == 50)
            .unwrap();
        assert!(matches!(m.behavior, Some(MarkerBehavior::PromoteToChapter)));
    }

    // Media source identity: bind from the committed event's own stamp

    /// A second synthetic session identity (restart / reconnect / replaced ring).
    const OTHER_SOURCE: crate::buffer::SourceId =
        match crate::buffer::SourceId::from_u128(0x5eed_0000_0000_0000_0000_0000_0000_0002) {
            Some(id) => id,
            None => unreachable!(),
        };

    fn push_gop_from(
        lock: &RwLock<Project>,
        seq: u64,
        pts_ms: u64,
        source: crate::buffer::SourceId,
    ) -> Result<bool, TakeMediaBindError> {
        live_apply_gop(
            &mut lock.write().unwrap(),
            false,
            seq,
            pts_ms,
            1000,
            None,
            false,
            source,
            NOW,
        )
    }

    fn recording_take(lock: &RwLock<Project>) -> Take {
        let p = lock.read().unwrap();
        let tid = p.recording_take_id.expect("a recording take");
        p.segments
            .iter()
            .flat_map(|s| s.takes.iter())
            .find(|t| t.id == tid)
            .cloned()
            .expect("recording take exists")
    }

    fn project_json(lock: &RwLock<Project>) -> String {
        serde_json::to_string(&*lock.read().unwrap()).unwrap()
    }

    #[test]
    fn first_gop_binds_the_events_own_source_and_generation_grows_per_gop_across_a_pause() {
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let t = recording_take(&lock);
        assert_eq!(
            t.media_source_id.as_deref(),
            Some(TEST_SOURCE.to_hex().as_str())
        );
        assert_eq!(
            t.media_generation,
            Some(3),
            "one revision bump per committed GOP"
        );
        // Pause/resume CONTINUES the same take (frozen capture behavior): same source, the
        // persisted revision keeps growing, and no source-triggered split happens.
        push_gop_resume(&lock, 3, 200_000);
        push_gop(&lock, 4, 201_000);
        let after = recording_take(&lock);
        assert_eq!(after.id, t.id);
        assert_eq!(after.media_source_id, t.media_source_id);
        assert_eq!(after.media_generation, Some(5));
        assert_eq!(lock.read().unwrap().segments[0].takes.len(), 1);
    }

    #[test]
    fn queued_event_from_another_source_is_refused_and_leaves_the_project_untouched() {
        // A delayed/queued event carries its OWN source stamp. If it names a different session
        // than the take is bound to (ring replaced, reconnect with a reissued seq but continuous
        // pts), it must neither extend the take nor be turned into a split.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let before = project_json(&lock);
        let bound = TEST_SOURCE.to_hex();
        let err = push_gop_from(&lock, 3, 4000, OTHER_SOURCE).unwrap_err();
        assert_eq!(
            err,
            TakeMediaBindError::SourceMismatch {
                take_id: recording_take(&lock).id,
                seq: 3,
                bound: bound.clone(),
                incoming: OTHER_SOURCE.to_hex(),
            }
        );
        assert_eq!(
            project_json(&lock),
            before,
            "refusal leaves the Project byte-identical"
        );
        // The bound session keeps growing the same take afterwards.
        assert_eq!(push_gop_from(&lock, 3, 4000, TEST_SOURCE), Ok(true));
        let t = recording_take(&lock);
        assert_eq!(t.media_source_id.as_deref(), Some(bound.as_str()));
        assert_eq!(t.media_generation, Some(4));
        assert_eq!(t.buffer_range.last_gop_index, 3);
    }

    #[test]
    fn reconnect_split_binds_the_fresh_take_to_the_new_source_and_freezes_the_old_binding() {
        // A real discontinuity (backward pts: reconnect/restart with reissued seqs) still splits
        // exactly as before; the frozen take keeps its old source + revision and the fresh take
        // binds to the NEW event's stamp. A late event still stamped with the OLD source cannot
        // touch the fresh take.
        let lock = RwLock::new(empty_project());
        start_stream(&lock);
        for i in 0..3u64 {
            push_gop(&lock, i, 1000 * (i + 1));
        }
        let old = recording_take(&lock);
        assert_eq!(push_gop_from(&lock, 0, 1000, OTHER_SOURCE), Ok(true));
        let p = lock.read().unwrap();
        assert_eq!(
            p.segments[0].takes.len(),
            2,
            "discontinuity split, not a refusal"
        );
        let frozen = p.segments[0].takes.iter().find(|t| t.id == old.id).unwrap();
        assert_eq!(frozen.media_source_id, old.media_source_id);
        assert_eq!(frozen.media_generation, old.media_generation);
        assert_eq!(frozen.buffer_range.last_gop_index, 2);
        drop(p);
        let fresh = recording_take(&lock);
        assert_ne!(fresh.id, old.id);
        assert_eq!(
            fresh.media_source_id.as_deref(),
            Some(OTHER_SOURCE.to_hex().as_str())
        );
        assert_eq!(fresh.media_generation, Some(1));
        assert_eq!(fresh.buffer_range.first_gop_index, 0);
        let before = project_json(&lock);
        let late = push_gop_from(&lock, 1, 2000, TEST_SOURCE).unwrap_err();
        assert!(
            matches!(late, TakeMediaBindError::SourceMismatch { take_id, seq: 1, .. } if take_id == fresh.id)
        );
        assert_eq!(project_json(&lock), before);
    }

    #[test]
    fn legacy_take_with_footage_and_no_source_proof_is_never_extended() {
        // A take restored from older JSON (footage, no persisted binding) must not be claimed by
        // a new session's media: a fresh GOP is refused with the Project untouched.
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        {
            let mut p = lock.write().unwrap();
            p.recording_take_id = Some(1);
            p.recording_segment_id = Some(1);
        }
        let before = project_json(&lock);
        let err = push_gop_from(&lock, 1, 2000, TEST_SOURCE).unwrap_err();
        assert_eq!(
            err,
            TakeMediaBindError::UnprovenExistingFootage { take_id: 1, seq: 1 }
        );
        assert_eq!(project_json(&lock), before);
        // Legacy JSON stays loadable: the identity fields are additive with serde defaults.
        let legacy = r#"{"id":9,"segmentId":1,"state":"active","durationMs":1000,"bufferRange":{"firstGopIndex":0,"lastGopIndex":0,"startTimestampMs":0,"endTimestampMs":1000},"markers":[],"notes":[],"tags":[],"recordedAt":"x","modifiedAt":"x"}"#;
        let decoded: Take = serde_json::from_str(legacy).expect("legacy take JSON loads");
        assert_eq!(decoded.media_source_id, None);
        assert_eq!(decoded.media_generation, None);
    }

    #[test]
    fn execute_marker_note_anchor_is_a_documented_noop() {
        let lock = project_with(vec![take(1, TakeState::Active, vec![])]);
        let before_json = serde_json::to_string(&get_impl(&lock).unwrap()).unwrap();
        let behavior = MarkerBehavior::NoteAnchor { note_id: 1 };
        let after = execute_marker_behavior_impl(&lock, 1, 1, None, &behavior).unwrap();
        assert_eq!(before_json, serde_json::to_string(&after).unwrap());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn slow_disk_undo_releases_event_lock_before_saving() {
        use crate::buffer::GopBuffer as _;
        use crate::recording::{self, IncomingGop};
        use crate::video::{Gop, MediaFrame};
        use std::sync::atomic::Ordering::SeqCst;
        use std::sync::Arc;
        use std::time::{Duration, Instant};

        let dir = tempfile::tempdir().unwrap();
        let mut state = crate::AppState::new(dir.path().to_path_buf());
        state.free_space = |_| Some(1 << 40);
        state.buffer.set_avc_sequence_header(vec![1, 2, 3]);
        state.buffer.set_aac_sequence_header(vec![4, 5]);
        let app = Arc::new(state);
        create_project_impl(&app, "SlowSave").unwrap();
        recording::prepare(&app).unwrap();
        recording::arm(&app, false).unwrap();

        let make_gop = |pts_ms: u64| {
            let mut gop = Gop::new(
                Duration::from_millis(pts_ms),
                Duration::from_millis(pts_ms),
                Duration::from_millis(1000),
            );
            gop.frames = vec![
                MediaFrame {
                    data: vec![0x65, 1, 2, 3, 4],
                    timestamp_ms: pts_ms as u32,
                    is_video: true,
                },
                MediaFrame {
                    data: vec![0xaf, 0x01, 1, 2, 3],
                    timestamp_ms: pts_ms as u32,
                    is_video: false,
                },
            ];
            gop
        };

        for pts_ms in [0, 1000] {
            let gop = make_gop(pts_ms);
            let pushed = app.buffer.push_next(gop.clone());
            let committed = recording::commit(
                &app,
                IncomingGop {
                    seq: pushed.seq,
                    epoch_id: pushed.epoch_id,
                    source_id: pushed.source_id,
                    pts_ms,
                    from_queue: false,
                    after_pause_epoch: None,
                    gop: &gop,
                },
            );
            assert!(!committed.stopped);
        }

        let before = app.project.read().unwrap().clone();
        rename_segment_impl(&app.project, 1, "Named").unwrap();
        push_undo(&app, before);
        assert_eq!(recording::pause(&app, true), Ok(true));

        // Simulate a slow disk on autosave during Undo.
        app.slow_save_ms.store(400, SeqCst);
        let undo_app = Arc::clone(&app);
        let undo_task = tokio::spawn(async move { undo_when_idle_locked(&undo_app).await });

        // Wait until the restore finished and autosave is running on the slow disk.
        let deadline = Instant::now() + Duration::from_secs(2);
        while app.project.read().unwrap().segments[0].label.is_some() {
            assert!(Instant::now() < deadline, "undo restore did not finish");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        // Resume, speak a group through the event_apply lock, and Pause again before the save finishes.
        assert!(recording::resume(&app, false).unwrap().was_paused);
        let wait_start = Instant::now();
        let spoken_guard = app.rtmp_server.lock_event_apply_transaction().await;
        assert!(
            wait_start.elapsed() < Duration::from_millis(200),
            "event_apply lock was held during slow save ({:?})",
            wait_start.elapsed()
        );
        let gop = make_gop(5000);
        let pushed = app.buffer.push_next(gop.clone());
        let committed = recording::commit(
            &app,
            IncomingGop {
                seq: pushed.seq,
                epoch_id: pushed.epoch_id,
                source_id: pushed.source_id,
                pts_ms: 5000,
                from_queue: false,
                after_pause_epoch: None,
                gop: &gop,
            },
        );
        drop(spoken_guard);
        assert!(!committed.stopped);
        assert!(committed.project.is_some());
        assert_eq!(recording::pause(&app, true), Ok(true));

        let undone = undo_task.await.unwrap().unwrap();
        assert_eq!(undone.segments[0].label, None);
        let now = app.project.read().unwrap().clone();
        assert_eq!(now.segments[0].takes[0].duration_ms, 3000);
        assert_eq!(now.segments[0].takes[0].buffer_range.last_gop_index, 2);
    }
}
