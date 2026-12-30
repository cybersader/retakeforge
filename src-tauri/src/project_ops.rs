//! Pure project mutations and take state transitions wrapped by Tauri commands.
//! Kept free of Tauri/IO with explicit `now` timestamps for deterministic testing.

use crate::types::{Segment, Take, TakeId, TakeState};

#[derive(Debug, PartialEq, Eq)]
pub enum OpError {
    TakeNotFound(TakeId),
}

/// The current Active take of a segment, if any (invariant: at most one).
pub fn active_take(seg: &Segment) -> Option<&Take> {
    seg.takes.iter().find(|t| t.state == TakeState::Active)
}

/// Append a freshly recorded take without superseding prior takes: a segment is a sequence
/// of kept parts, so multiple `Active` takes coexist while `Project.recording_take_id` tracks
/// which take is currently growing. Callers in `project_commands` apply verb-specific state
/// transitions (+Take keeps prior, Retry demotes to Alternative).
pub fn add_take(seg: &mut Segment, take: Take, now: &str) {
    seg.takes.push(take);
    seg.modified_at = now.to_string();
}

/// Set a take's state (the Good/Alt/Discard/Active quick-actions).
///
/// Setting a take `Active` enforces the one-active invariant by demoting any other
/// Active take to `Alternative` (a manual re-pick keeps the old pick around as an
/// option — distinct from the retry path, which supersedes).
///
/// DECISION FLAGGED: manual re-pick → prior active becomes `Alternative` (least
/// destructive). If product intent is "manual re-pick also supersedes," change the
/// demote target here. Left as Alternative pending confirmation.
pub fn set_take_state(
    seg: &mut Segment,
    take_id: TakeId,
    state: TakeState,
    now: &str,
) -> Result<(), OpError> {
    // Corrected take model: MANY takes can be kept (`Active`/Good) in a segment, so setting one
    // take's keep-status does NOT demote the others (a segment is a sequence of good parts).
    let t = seg
        .takes
        .iter_mut()
        .find(|t| t.id == take_id)
        .ok_or(OpError::TakeNotFound(take_id))?;
    t.state = state;
    t.discarded_running = false;
    t.modified_at = now.to_string();
    seg.modified_at = now.to_string();
    Ok(())
}

/// Stream stopped mid-take: the Active take is system-`Abandoned`. No-op if none.
pub fn abandon_active(seg: &mut Segment, now: &str) {
    for t in seg.takes.iter_mut() {
        if t.state == TakeState::Active {
            t.state = TakeState::Abandoned;
            t.modified_at = now.to_string();
        }
    }
    seg.modified_at = now.to_string();
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    const NOW: &str = "2026-05-26T00:00:00.000Z";

    fn take(id: TakeId, state: TakeState) -> Take {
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
            markers: vec![],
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
            take_ownership_id: None,
        }
    }

    fn seg(takes: Vec<Take>) -> Segment {
        Segment {
            id: 1,
            label: Some("Intro".into()),
            takes,
            notes: vec![],
            tags: vec![],
            order: 0,
            created_at: NOW.into(),
            modified_at: NOW.into(),
        }
    }

    fn count_active(s: &Segment) -> usize {
        s.takes
            .iter()
            .filter(|t| t.state == TakeState::Active)
            .count()
    }

    #[test]
    fn add_take_keeps_prior_take_many_kept_allowed() {
        // Corrected model: add_take does NOT supersede — a segment is a sequence of kept parts.
        let mut s = seg(vec![take(1, TakeState::Active)]);
        add_take(&mut s, take(2, TakeState::Active), NOW);
        assert_eq!(s.takes[0].state, TakeState::Active); // prior KEPT
        assert_eq!(s.takes[1].state, TakeState::Active);
        assert_eq!(count_active(&s), 2); // MANY kept takes coexist now
    }

    #[test]
    fn set_take_state_does_not_demote_other_kept_takes() {
        let mut s = seg(vec![
            take(1, TakeState::Active),
            take(2, TakeState::Alternative),
        ]);
        set_take_state(&mut s, 2, TakeState::Active, NOW).unwrap();
        assert_eq!(s.takes[0].state, TakeState::Active); // NOT demoted
        assert_eq!(s.takes[1].state, TakeState::Active);
        assert_eq!(count_active(&s), 2);
    }

    #[test]
    fn discarding_active_leaves_no_active() {
        let mut s = seg(vec![take(1, TakeState::Active)]);
        set_take_state(&mut s, 1, TakeState::Discarded, NOW).unwrap();
        assert_eq!(count_active(&s), 0);
        assert_eq!(s.takes[0].state, TakeState::Discarded);
    }

    #[test]
    fn set_state_on_missing_take_errors() {
        let mut s = seg(vec![take(1, TakeState::Active)]);
        assert_eq!(
            set_take_state(&mut s, 99, TakeState::Discarded, NOW),
            Err(OpError::TakeNotFound(99))
        );
    }

    #[test]
    fn abandon_active_marks_abandoned() {
        let mut s = seg(vec![take(1, TakeState::Active)]);
        abandon_active(&mut s, NOW);
        assert_eq!(s.takes[0].state, TakeState::Abandoned);
        assert_eq!(count_active(&s), 0);
    }

    #[test]
    fn many_kept_takes_coexist_in_a_segment() {
        // The whole point of the corrected model: +Take/+Take keeps every part.
        let mut s = seg(vec![take(1, TakeState::Active)]);
        add_take(&mut s, take(2, TakeState::Active), NOW);
        add_take(&mut s, take(3, TakeState::Active), NOW);
        assert_eq!(count_active(&s), 3); // a segment = a sequence of 3 good parts
                                         // Discarding one doesn't touch the others.
        set_take_state(&mut s, 2, TakeState::Discarded, NOW).unwrap();
        assert_eq!(count_active(&s), 2);
        assert_eq!(s.takes[1].state, TakeState::Discarded);
    }
}
