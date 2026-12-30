//! EDL derivation: the assembled-output Edit Decision List is derived from project state
//! on demand and never persisted. Mirrors `src/types/primitives.ts`.
//!
//! Legacy `edit.rs` handles exclusion-based EDLs over the flat GOP buffer; this module
//! derives segment/take EDLs from `Project`. Pure logic with no Tauri dependencies.

use crate::types::{
    ChapterSource, Edl, EdlChapter, EdlEntry, MarkerBehavior, MarkerRef, Project, Segment,
    SegmentRef, TakeRef,
};

/// Derive the EDL for a project using full take spans (no per-take trims). See
/// `derive_edl_honoring_trims` below for the opt-in GOP-snapped trim variant.
///
/// Walks segments in `order`, emits entries and a segment-start chapter at the running output
/// offset for segments with shipping takes, and emits chapters for `promote-to-chapter` markers
/// in final-output time so the first segment chapter lands at 00:00.
pub fn derive_edl(project: &Project) -> Edl {
    derive_edl_impl(project, false)
}

/// Same walk as `derive_edl`, using `derive_take_trim` (outward GOP-snapped verb-press
/// timestamps) for each shipping take's `(in_ms, out_ms)` instead of the full `(0, duration_ms)`.
///
/// Chapter offsets automatically re-base onto clipped spans via the same running cursor
/// (`cursor_ms += out_ms.saturating_sub(in_ms)`). Callers exporting footage should also clip
/// each entry's GOP seq range via `clip_buffer_range_to_trim` (`commands::export_project`
/// behind its default-off `honor_trims` flag).
pub fn derive_edl_honoring_trims(project: &Project) -> Edl {
    derive_edl_impl(project, true)
}

fn derive_edl_impl(project: &Project, honor_trims: bool) -> Edl {
    let mut entries: Vec<EdlEntry> = Vec::new();
    let mut chapters: Vec<EdlChapter> = Vec::new();
    let mut cursor_ms: u64 = 0; // running offset in the assembled output

    // Segments in explicit order (don't trust Vec order).
    let mut segs: Vec<&Segment> = project.segments.iter().collect();
    segs.sort_by_key(|s| s.order);

    for seg in segs {
        // Inclusion is driven by each take state's projection (`ships()`): every shipping
        // take in a segment concatenates in order; segments with none are omitted.
        let shipping: Vec<_> = seg.takes.iter().filter(|t| t.state.ships()).collect();
        if shipping.is_empty() {
            continue;
        }

        // (2) ONE segment-start chapter, at the segment's first shipped part. Title falls back
        // to the segment label, or "Segment {id}" if unlabeled.
        chapters.push(EdlChapter {
            position_ms: cursor_ms,
            label: seg
                .label
                .clone()
                .unwrap_or_else(|| format!("Segment {}", seg.id)),
            source: ChapterSource::Segment {
                reference: SegmentRef {
                    project: project.id,
                    segment: seg.id,
                },
            },
        });

        for take in shipping {
            // Default to full take span; `honor_trims` uses the GOP-snapped derived trim.
            let (in_ms, out_ms): (u64, u64) = if honor_trims {
                derive_take_trim(take)
            } else {
                (0, take.duration_ms)
            };

            entries.push(EdlEntry {
                segment_ref: SegmentRef {
                    project: project.id,
                    segment: seg.id,
                },
                take_ref: TakeRef {
                    project: project.id,
                    segment: seg.id,
                    take: take.id,
                },
                in_ms,
                out_ms,
            });

            // (3) promoted-marker chapters within this take's trimmed window, in output time.
            for m in &take.markers {
                if matches!(m.behavior, Some(MarkerBehavior::PromoteToChapter))
                    && m.position_ms >= in_ms
                    && m.position_ms <= out_ms
                {
                    chapters.push(EdlChapter {
                        position_ms: cursor_ms + (m.position_ms - in_ms),
                        label: m.label.clone(),
                        source: ChapterSource::Marker {
                            reference: MarkerRef {
                                project: project.id,
                                segment: seg.id,
                                take: take.id,
                                marker: m.id,
                            },
                        },
                    });
                }
            }

            cursor_ms += out_ms.saturating_sub(in_ms);
        }
    }

    Edl {
        project_id: project.id,
        entries,
        chapters,
    }
}

/// GOP-snapped trim derivation: converts a take's recorded verb-press timestamps
/// (`press_started_ms` / `press_ended_ms`, on the same stream-clock ms axis as
/// `buffer_range.*_timestamp_ms`) into a take-relative `(in_ms, out_ms)` trim snapped outward
/// so no intended footage is lost.
///
/// Outward snapping floors `in_ms` to the enclosing GOP start and ceils `out_ms` to the
/// enclosing GOP end using the uniform-GOP estimate `duration_ms / gop_count`.
///
/// Conservative fallbacks:
/// - Missing timestamps fall back to `(0, duration_ms)` (legacy projects, demo seed, auto-splits).
/// - A press mapping outside the take's gap-free timeline (for example, stale/frozen across a
///   pause gap) falls back to the safe full-range boundary rather than dropping footage.
pub fn derive_take_trim(take: &crate::types::Take) -> (u64, u64) {
    let duration = take.duration_ms;
    if duration == 0 {
        return (0, 0);
    }
    let gop_count = take
        .buffer_range
        .last_gop_index
        .saturating_sub(take.buffer_range.first_gop_index)
        .saturating_add(1)
        .max(1);
    let avg_gop_ms = (duration / gop_count).max(1);
    let start = take.buffer_range.start_timestamp_ms;

    let in_ms = match take.press_started_ms {
        Some(press) => {
            let rel = press.saturating_sub(start); // backward-clock guard: clamps to 0
            let snapped = (rel / avg_gop_ms) * avg_gop_ms; // floor -> outward (keep earlier)
            if snapped >= duration {
                0
            } else {
                snapped
            } // untrustworthy (pause-skewed) -> full
        }
        None => 0,
    };

    let out_ms = match take.press_ended_ms {
        Some(press) => {
            let rel = press.saturating_sub(start);
            if rel == 0 {
                duration // press at/behind this take's own start -> can't trim to nothing
            } else {
                let snapped = rel.div_ceil(avg_gop_ms) * avg_gop_ms; // ceil -> outward (keep later)
                if snapped == 0 || snapped > duration {
                    duration
                } else {
                    snapped
                }
            }
        }
        None => duration,
    };

    // Collapse degenerate or inverted snapped trims (such as two rapid verbs stamped on the
    // same last-GOP pts) to the full range so chapter duration math and GOP range clipping
    // stay consistent instead of counting 0ms while exporting the whole take.
    if out_ms <= in_ms {
        return (0, duration);
    }
    (in_ms, out_ms)
}

/// Clip a take's `buffer_range` (global GOP seq indices) to the whole-GOP subrange covering
/// `(in_ms, out_ms)`, used by `commands::export_project` when `honor_trims` is enabled.
///
/// Uses the same uniform-GOP estimate (`avg_gop_ms = duration_ms / gop_count`) as
/// `derive_take_trim`, flooring `in_ms` and ceiling `out_ms` so outward snapping in ms-space
/// and seq-space match without dropping footage.
///
/// Falls back defensively to the full take range for:
/// - zero-duration takes;
/// - inverted or out-of-range inputs (`out_ms <= in_ms` or `out_ms > duration_ms`, guarding
///   direct callers even though `derive_take_trim` already collapses degenerate pairs);
/// - extreme rounding that collapses the kept GOP span (logged via `tracing::warn!`).
pub fn clip_buffer_range_to_trim(
    take: &crate::types::Take,
    in_ms: u64,
    out_ms: u64,
) -> crate::types::BufferRange {
    let full = take.buffer_range.clone();
    let duration = take.duration_ms;

    if duration == 0 {
        return full; // nothing to clip against
    }
    if out_ms <= in_ms || out_ms > duration {
        tracing::warn!(
            "clip_buffer_range_to_trim: pathological trim ({in_ms}, {out_ms}) for a {duration}ms \
             take -- falling back to the FULL range (no footage dropped)"
        );
        return full;
    }

    let gop_count = full
        .last_gop_index
        .saturating_sub(full.first_gop_index)
        .saturating_add(1)
        .max(1);
    let avg_gop_ms = (duration / gop_count).max(1);

    let first_offset = (in_ms / avg_gop_ms).min(gop_count - 1);
    let last_offset_excl = out_ms.div_ceil(avg_gop_ms).min(gop_count);
    if last_offset_excl <= first_offset {
        tracing::warn!(
            "clip_buffer_range_to_trim: GOP-snap math degenerated for ({in_ms}, {out_ms}) over \
             {gop_count} GOP(s) -- falling back to the FULL range"
        );
        return full;
    }
    let last_offset = last_offset_excl - 1;

    // NOTE: `start_timestamp_ms`/`end_timestamp_ms` are approximate (same uniform-GOP averaging as
    // the index math above) — `commands::export_project` only reads `first_gop_index` /
    // `last_gop_index` to resolve footage, so this is cosmetic, not load-bearing.
    crate::types::BufferRange {
        first_gop_index: full.first_gop_index + first_offset,
        last_gop_index: full.first_gop_index + last_offset,
        start_timestamp_ms: full.start_timestamp_ms + first_offset * avg_gop_ms,
        end_timestamp_ms: full.start_timestamp_ms + last_offset_excl * avg_gop_ms,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::*;

    fn ts() -> String {
        "2026-05-26T00:00:00.000Z".into()
    }

    fn take(id: TakeId, state: TakeState, dur: u64, markers: Vec<Marker>) -> Take {
        Take {
            id,
            segment_id: 0,
            state,
            duration_ms: dur,
            buffer_range: BufferRange {
                first_gop_index: 0,
                last_gop_index: 0,
                start_timestamp_ms: 0,
                end_timestamp_ms: dur,
            },
            markers,
            notes: vec![],
            tags: vec![],
            moved_from: None,
            recorded_at: ts(),
            modified_at: ts(),
            press_started_ms: None,
            press_ended_ms: None,
            discarded_running: false,
            media_source_id: None,
            media_generation: None,
            take_ownership_id: None,
        }
    }

    fn seg(id: SegmentId, order: u32, label: Option<&str>, takes: Vec<Take>) -> Segment {
        Segment {
            id,
            label: label.map(|s| s.to_string()),
            takes,
            notes: vec![],
            tags: vec![],
            order,
            created_at: ts(),
            modified_at: ts(),
        }
    }

    fn chapter_marker(id: MarkerId, pos: u64, label: &str) -> Marker {
        Marker {
            id,
            take_id: 0,
            position_ms: pos,
            marker_type: MarkerType::Chapter,
            label: label.into(),
            behavior: Some(MarkerBehavior::PromoteToChapter),
            color: None,
            created_at: ts(),
            modified_at: ts(),
        }
    }

    fn project(segments: Vec<Segment>) -> Project {
        Project {
            id: 1,
            workspace_id: "w".into(),
            name: "p".into(),
            description: None,
            segments,
            status: ProjectStatus::Culled,
            export_targets: vec![],
            settings: ScopedSettings::default(),
            created_at: ts(),
            modified_at: ts(),
            last_opened_at: ts(),
            recording_segment_id: None,
            recording_take_id: None,
            recording_insert_after: None,
            pending_press_started_ms: None,
            rewound: None,
            recording_run: 0,
        }
    }

    #[test]
    fn active_take_per_segment_produces_entries_in_order() {
        let p = project(vec![
            seg(
                2,
                1,
                Some("Demo"),
                vec![take(1, TakeState::Active, 2000, vec![])],
            ),
            seg(
                1,
                0,
                Some("Intro"),
                vec![take(1, TakeState::Active, 1000, vec![])],
            ),
        ]);
        let edl = derive_edl(&p);
        assert_eq!(edl.entries.len(), 2);
        // sorted by segment.order → Intro(seg 1) first, Demo(seg 2) second
        assert_eq!(edl.entries[0].segment_ref.segment, 1);
        assert_eq!(edl.entries[1].segment_ref.segment, 2);
    }

    #[test]
    fn segment_without_active_take_is_omitted() {
        let p = project(vec![
            seg(
                1,
                0,
                Some("Intro"),
                vec![take(1, TakeState::Active, 1000, vec![])],
            ),
            seg(
                2,
                1,
                Some("Dead"),
                vec![take(1, TakeState::Discarded, 500, vec![])],
            ),
        ]);
        let edl = derive_edl(&p);
        assert_eq!(edl.entries.len(), 1);
        assert_eq!(edl.entries[0].segment_ref.segment, 1);
    }

    #[test]
    fn segment_start_chapter_is_default_and_first_is_at_zero() {
        let p = project(vec![
            seg(
                1,
                0,
                Some("Intro"),
                vec![take(1, TakeState::Active, 1000, vec![])],
            ),
            seg(
                2,
                1,
                Some("Demo"),
                vec![take(1, TakeState::Active, 2000, vec![])],
            ),
        ]);
        let edl = derive_edl(&p);
        let seg_chaps: Vec<_> = edl
            .chapters
            .iter()
            .filter(|c| matches!(c.source, ChapterSource::Segment { .. }))
            .collect();
        assert_eq!(seg_chaps.len(), 2);
        assert_eq!(seg_chaps[0].position_ms, 0); // first chapter at 0:00
        assert_eq!(seg_chaps[0].label, "Intro");
        assert_eq!(seg_chaps[1].position_ms, 1000); // after Intro's 1000ms
        assert_eq!(seg_chaps[1].label, "Demo");
    }

    #[test]
    fn promoted_marker_chapter_position_is_output_relative() {
        // Intro 1000ms, then Demo (active) with a promote-to-chapter marker at 500ms.
        let demo = seg(
            2,
            1,
            Some("Demo"),
            vec![take(
                7,
                TakeState::Active,
                2000,
                vec![chapter_marker(3, 500, "The hook")],
            )],
        );
        let p = project(vec![
            seg(
                1,
                0,
                Some("Intro"),
                vec![take(1, TakeState::Active, 1000, vec![])],
            ),
            demo,
        ]);
        let edl = derive_edl(&p);
        let marker_chap = edl
            .chapters
            .iter()
            .find(|c| matches!(c.source, ChapterSource::Marker { .. }))
            .expect("expected a marker-sourced chapter");
        // cursor after Intro (1000) + marker pos (500) = 1500
        assert_eq!(marker_chap.position_ms, 1500);
        assert_eq!(marker_chap.label, "The hook");
    }

    #[test]
    fn unlabeled_segment_falls_back_to_segment_id_title() {
        let p = project(vec![seg(
            5,
            0,
            None,
            vec![take(1, TakeState::Active, 1000, vec![])],
        )]);
        let edl = derive_edl(&p);
        assert_eq!(edl.chapters[0].label, "Segment 5");
    }

    #[test]
    fn take_state_projection_drives_what_ships() {
        use crate::types::Projection;
        // Only Good (active) ships; everything else does NOT (the registry's fixed projection).
        assert_eq!(TakeState::Active.projection(), Projection::Ships);
        assert!(TakeState::Active.ships());
        for s in [
            TakeState::Alternative,
            TakeState::Discarded,
            TakeState::Superseded,
            TakeState::Abandoned,
        ] {
            assert!(!s.ships(), "{s:?} must not ship");
        }
        assert_eq!(TakeState::Alternative.projection(), Projection::Backup);
        assert_eq!(TakeState::Discarded.projection(), Projection::Excluded);
        assert_eq!(TakeState::Abandoned.projection(), Projection::Scrapped);
    }

    #[test]
    fn all_good_takes_in_a_segment_ship_in_sequence() {
        // Corrected take model: a segment is a SEQUENCE of good parts — BOTH Good takes ship,
        // concatenated in take order, with ONE segment chapter and a promoted marker in the
        // SECOND take offset by the first take's duration.
        let p = project(vec![
            seg(
                1,
                0,
                Some("Intro"),
                vec![
                    take(1, TakeState::Active, 1000, vec![]),
                    take(2, TakeState::Alternative, 999, vec![]), // backup — does not ship
                    take(
                        3,
                        TakeState::Active,
                        2000,
                        vec![chapter_marker(9, 500, "Part two hook")],
                    ),
                ],
            ),
            seg(
                2,
                1,
                Some("Demo"),
                vec![take(4, TakeState::Active, 700, vec![])],
            ),
        ]);
        let edl = derive_edl(&p);
        // entries: take 1 + take 3 (seg 1), take 4 (seg 2) — ALT omitted
        assert_eq!(edl.entries.len(), 3);
        assert_eq!(edl.entries[0].take_ref.take, 1);
        assert_eq!(edl.entries[1].take_ref.take, 3);
        assert_eq!(edl.entries[2].take_ref.take, 4);
        // ONE segment chapter per segment; Demo's starts after BOTH of Intro's parts (1000+2000)
        let seg_chaps: Vec<_> = edl
            .chapters
            .iter()
            .filter(|c| matches!(c.source, ChapterSource::Segment { .. }))
            .collect();
        assert_eq!(seg_chaps.len(), 2);
        assert_eq!(seg_chaps[0].position_ms, 0);
        assert_eq!(seg_chaps[1].position_ms, 3000);
        // the marker in take 3 lands at take1(1000) + 500 in output time
        let mark = edl
            .chapters
            .iter()
            .find(|c| matches!(c.source, ChapterSource::Marker { .. }))
            .unwrap();
        assert_eq!(mark.position_ms, 1500);
    }

    #[test]
    fn edl_ships_by_projection_not_hardcoded_active() {
        // A segment whose only take is an Alternative (projection = Backup) ships nothing → omitted.
        let p = project(vec![
            seg(
                1,
                0,
                Some("In"),
                vec![take(1, TakeState::Active, 1000, vec![])],
            ),
            seg(
                2,
                1,
                Some("Alt"),
                vec![take(2, TakeState::Alternative, 500, vec![])],
            ),
        ]);
        let edl = derive_edl(&p);
        assert_eq!(edl.entries.len(), 1);
        assert_eq!(edl.entries[0].segment_ref.segment, 1);
    }

    // derive_take_trim tests

    /// Builds a take spanning `gop_count` GOPs of `avg_gop_ms` each (so `duration_ms =
    /// gop_count * avg_gop_ms`), starting at `start_ts`, with the given press timestamps.
    fn trim_take(
        gop_count: u64,
        avg_gop_ms: u64,
        start_ts: u64,
        press_started_ms: Option<u64>,
        press_ended_ms: Option<u64>,
    ) -> Take {
        let duration = gop_count * avg_gop_ms;
        Take {
            id: 1,
            segment_id: 1,
            state: TakeState::Active,
            duration_ms: duration,
            buffer_range: BufferRange {
                first_gop_index: 100,
                last_gop_index: 100 + gop_count - 1,
                start_timestamp_ms: start_ts,
                end_timestamp_ms: start_ts + duration,
            },
            markers: vec![],
            notes: vec![],
            tags: vec![],
            moved_from: None,
            recorded_at: ts(),
            modified_at: ts(),
            press_started_ms,
            press_ended_ms,
            discarded_running: false,
            media_source_id: None,
            media_generation: None,
            take_ownership_id: None,
        }
    }

    #[test]
    fn missing_timestamps_yield_the_full_range() {
        let t = trim_take(5, 1000, 0, None, None);
        assert_eq!(derive_take_trim(&t), (0, 5000));
    }

    #[test]
    fn press_exactly_on_a_gop_boundary_does_not_round() {
        // 5 GOPs of 1000ms each; started exactly at 1000ms in, ended exactly at 4000ms in —
        // both already GOP-aligned, so snapping must be a no-op.
        let t = trim_take(5, 1000, 0, Some(1000), Some(4000));
        assert_eq!(derive_take_trim(&t), (1000, 4000));
    }

    #[test]
    fn press_mid_gop_snaps_outward_never_inward() {
        // Started 1400ms in (mid third GOP, [1000,2000)) -> floor to 1000 (keep the whole GOP,
        // not just the part after the press). Ended 3400ms in -> ceil to 4000 (keep the whole
        // trailing GOP the press landed in, not cut it short).
        let t = trim_take(5, 1000, 0, Some(1400), Some(3400));
        assert_eq!(derive_take_trim(&t), (1000, 4000));
    }

    #[test]
    fn press_started_before_take_start_clamps_to_zero() {
        // A stale/backward stream-clock reading (e.g. logged during a pause) can read BEFORE
        // this take's own first GOP — must clamp to 0, never underflow or produce a bogus
        // negative-width trim.
        let t = trim_take(5, 1000, 10_000, Some(2_000), None);
        assert_eq!(derive_take_trim(&t), (0, 5000));
    }

    #[test]
    fn pause_skewed_raw_pts_distance_falls_back_to_full_range() {
        // The take's real (gap-free) duration is 5 GOPs * 1000ms = 5000ms, but it spans a pause:
        // the RAW pts distance from start to a press logged right after resume can be far larger
        // than duration_ms (the pause gap isn't excluded from the stream clock, only from
        // duration_ms). Both ends should fall back to the safe full-range boundary rather than
        // snapping to a proportionally-wrong position.
        let t = trim_take(5, 1000, 0, Some(500_000), Some(500_100));
        let (in_ms, out_ms) = derive_take_trim(&t);
        assert_eq!(in_ms, 0);
        assert_eq!(out_ms, 5000);
    }

    #[test]
    fn out_never_lands_before_in() {
        // Pathological ordering (press_ended logged "before" press_started in stream-clock terms)
        // must never yield an inverted / negative-width trim.
        let t = trim_take(5, 1000, 0, Some(4000), Some(500));
        let (in_ms, out_ms) = derive_take_trim(&t);
        assert!(out_ms >= in_ms);
    }

    #[test]
    fn zero_duration_take_yields_zero_zero() {
        let t = trim_take(0, 1000, 0, Some(0), Some(0));
        assert_eq!(t.duration_ms, 0);
        assert_eq!(derive_take_trim(&t), (0, 0));
    }

    // derive_edl_honoring_trims and default derive_edl parity tests

    #[test]
    fn honoring_trims_uses_derive_take_trim_and_rebases_chapters() {
        // A 5-GOP (5000ms) take pressed [1400,3400] -> GOP-snaps to (1000, 4000), so only 3000ms
        // of it ships. A second segment follows with a full, untrimmed take. The segment chapter
        // for the SECOND segment must land at the CLIPPED first segment's duration (3000), not its
        // full duration (5000) — proving chapter offsets re-base off clipped spans automatically.
        let mut t1 = trim_take(5, 1000, 0, Some(1400), Some(3400));
        t1.segment_id = 1;
        let t2 = take(2, TakeState::Active, 700, vec![]);
        let p = project(vec![
            seg(1, 0, Some("Intro"), vec![t1]),
            seg(2, 1, Some("Demo"), vec![t2]),
        ]);

        let edl = derive_edl_honoring_trims(&p);
        assert_eq!(edl.entries[0].in_ms, 1000);
        assert_eq!(edl.entries[0].out_ms, 4000);
        let seg_chaps: Vec<_> = edl
            .chapters
            .iter()
            .filter(|c| matches!(c.source, ChapterSource::Segment { .. }))
            .collect();
        assert_eq!(seg_chaps[0].position_ms, 0);
        assert_eq!(seg_chaps[1].position_ms, 3000); // clipped span, NOT the untrimmed 5000
    }

    #[test]
    fn derive_edl_default_ignores_trims_even_when_press_timestamps_exist() {
        // Same trimmable take, but through the default `derive_edl` (full span).
        // Proves the flag-off path stays byte-identical even when a take has press timestamps
        // that would otherwise trim it.
        let t1 = trim_take(5, 1000, 0, Some(1400), Some(3400));
        let p = project(vec![seg(1, 0, Some("Intro"), vec![t1])]);
        let edl = derive_edl(&p);
        assert_eq!(edl.entries[0].in_ms, 0);
        assert_eq!(edl.entries[0].out_ms, 5000);
    }

    // clip_buffer_range_to_trim tests (ms trim -> GOP seq subrange)

    #[test]
    fn clip_keeps_a_single_gop_trim_fully_inside_it() {
        // 5 GOPs of 1000ms each, indices 100..104. A trim fully inside GOP index 1 ([1000,2000))
        // must keep exactly that one GOP, not drop it as "too small to matter".
        let t = trim_take(5, 1000, 0, None, None);
        let r = clip_buffer_range_to_trim(&t, 1200, 1800);
        assert_eq!(r.first_gop_index, 101);
        assert_eq!(r.last_gop_index, 101);
    }

    #[test]
    fn clip_at_exact_gop_boundaries() {
        let t = trim_take(5, 1000, 0, None, None);
        let r = clip_buffer_range_to_trim(&t, 1000, 4000);
        assert_eq!(r.first_gop_index, 101); // GOP 1
        assert_eq!(r.last_gop_index, 103); // GOP 3 (keeps 1,2,3 -> 3000ms, matches (1000,4000))
    }

    #[test]
    fn clip_full_range_is_unchanged() {
        // (0, duration_ms) — the "no press timestamps" / untrimmed default — must map back onto
        // the IDENTICAL seq range, so flag-on with an untrimmed take still exports everything.
        let t = trim_take(5, 1000, 0, None, None);
        let full = t.buffer_range.clone();
        let r = clip_buffer_range_to_trim(&t, 0, t.duration_ms);
        assert_eq!(r.first_gop_index, full.first_gop_index);
        assert_eq!(r.last_gop_index, full.last_gop_index);
    }

    #[test]
    fn clip_full_range_is_unchanged_when_duration_not_evenly_divisible_by_gop_count() {
        // A REAL take can have duration_ms independent of gop_count * avg_gop_ms (real GOPs vary
        // in length): duration=10ms over 3 GOPs -> avg_gop_ms floors to 3 (10/3), so a naive
        // `out_ms.div_ceil(avg_gop_ms)` on the FULL 10ms span overshoots to 4 "GOPs" for only 3
        // real ones. Must clamp back to the take's actual GOP count instead of pretending a 4th
        // GOP exists (this is what `.min(gop_count)` on `last_offset_excl` guards).
        let t = Take {
            id: 1,
            segment_id: 1,
            state: TakeState::Active,
            duration_ms: 10,
            buffer_range: BufferRange {
                first_gop_index: 100,
                last_gop_index: 102,
                start_timestamp_ms: 0,
                end_timestamp_ms: 10,
            },
            markers: vec![],
            notes: vec![],
            tags: vec![],
            moved_from: None,
            recorded_at: ts(),
            modified_at: ts(),
            press_started_ms: None,
            press_ended_ms: None,
            discarded_running: false,
            media_source_id: None,
            media_generation: None,
            take_ownership_id: None,
        };
        let full = t.buffer_range.clone();
        let r = clip_buffer_range_to_trim(&t, 0, t.duration_ms);
        assert_eq!(r.first_gop_index, full.first_gop_index);
        assert_eq!(r.last_gop_index, full.last_gop_index);
    }

    #[test]
    fn clip_pathological_out_before_in_falls_back_to_full_range() {
        let t = trim_take(5, 1000, 0, None, None);
        let full = t.buffer_range.clone();
        let r = clip_buffer_range_to_trim(&t, 4000, 500); // inverted input, defended anyway
        assert_eq!(r.first_gop_index, full.first_gop_index);
        assert_eq!(r.last_gop_index, full.last_gop_index);
    }

    #[test]
    fn clip_out_ms_past_duration_falls_back_to_full_range() {
        let t = trim_take(5, 1000, 0, None, None);
        let full = t.buffer_range.clone();
        let r = clip_buffer_range_to_trim(&t, 0, t.duration_ms + 1); // out of range, defended
        assert_eq!(r.first_gop_index, full.first_gop_index);
        assert_eq!(r.last_gop_index, full.last_gop_index);
    }

    #[test]
    fn clip_zero_duration_take_falls_back_to_full_range() {
        let t = trim_take(0, 1000, 0, None, None);
        let full = t.buffer_range.clone();
        let r = clip_buffer_range_to_trim(&t, 0, 0);
        assert_eq!(r.first_gop_index, full.first_gop_index);
        assert_eq!(r.last_gop_index, full.last_gop_index);
    }

    #[test]
    fn clip_single_gop_span_never_produces_an_empty_range() {
        // A take that's exactly ONE GOP wide, trimmed to a sub-window fully inside it — must keep
        // that one GOP, never collapse to an empty range (the "spans of 1 GOP" edge case).
        let t = trim_take(1, 1000, 0, None, None);
        let r = clip_buffer_range_to_trim(&t, 200, 800);
        assert_eq!(r.first_gop_index, t.buffer_range.first_gop_index);
        assert_eq!(r.last_gop_index, t.buffer_range.last_gop_index);
    }

    #[test]
    fn degenerate_equal_presses_collapse_to_full_range_not_zero_length() {
        // Two rapid verbs stamped from the same last-GOP pts must collapse to the full range
        // at the source so chapter timing and GOP clipping stay consistent.
        let t = trim_take(5, 1000, 0, Some(2000), Some(2000));
        assert_eq!(derive_take_trim(&t), (0, 5000));
        // And the clip of that derived trim is the identity — chapters and mux both see 5s.
        let r = clip_buffer_range_to_trim(&t, 0, 5000);
        assert_eq!(r.first_gop_index, t.buffer_range.first_gop_index);
        assert_eq!(r.last_gop_index, t.buffer_range.last_gop_index);
    }

    #[test]
    fn clip_matches_derive_take_trim_output_for_a_realistic_press() {
        // End-to-end sanity: feed `clip_buffer_range_to_trim` the EXACT output of
        // `derive_take_trim` for the same press timestamps used in
        // `press_mid_gop_snaps_outward_never_inward`, and confirm the seq subrange keeps the same
        // 3 GOPs (1,2,3) the ms-space trim (1000,4000) implies.
        let t = trim_take(5, 1000, 0, Some(1400), Some(3400));
        let (in_ms, out_ms) = derive_take_trim(&t);
        let r = clip_buffer_range_to_trim(&t, in_ms, out_ms);
        assert_eq!(r.first_gop_index, 101);
        assert_eq!(r.last_gop_index, 103);
    }
}
