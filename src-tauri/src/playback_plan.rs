//! Pure playback-plan evidence for scoped take preview initialization.
//!
//! The preview player needs to tell three different things apart before it allocates any
//! media resource:
//!
//! 1. media that could not be resolved at all (missing footage -> explicit error),
//! 2. a resolved GOP that genuinely carries no audio packets (frameless),
//! 3. codec/header evidence that does not belong to the media being previewed.
//!
//! The legacy fragment endpoints collapse (1) and (2) into an empty response, and the init
//! endpoints resolve headers globally (live latch, else ANY spool sidecar), so a take can be
//! handed a neighbouring recording's AAC config. This module holds the decision logic for the
//! additive read-only evidence command; all IO (GOP resolution, sidecar reads) stays in
//! `commands.rs` so the rules below are directly testable with synthetic fixtures.
//!
//! Deliberately NOT here: silence synthesis, sparse-audio support, muting, skipping, or any
//! change to media. A genuinely mixed audio-packet layout is reported as unsupported.

use serde::Serialize;

/// Per-request bound. The frontend pages a take in 5,000-sequence windows, so one page is one
/// request; the total is bounded by the caller's page limit.
pub const MAX_PLAN_SEQS: usize = 5_000;

/// How many example sequences travel with a mixed-layout verdict (message material only).
const SAMPLE_LIMIT: usize = 4;

/// Evidence for one resolved GOP: its real playback duration, its stored duration on disk
/// (shorter in older recordings, used to place stored markers on the same picture), and whether
/// it carries audio packets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GopEvidence {
    pub seq: u64,
    pub duration_ms: u64,
    pub stored_duration_ms: u64,
    pub has_audio: bool,
}

/// The audio layout of the SELECTED media, decided by packet presence only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioLayout {
    /// Every resolved selected GOP carries audio packets: audio is required, and an empty or
    /// failed audio fragment is a real failure.
    Required,
    /// No resolved selected GOP carries audio packets: evidence-backed video-only playback.
    /// A stale global AAC config alone must never produce this verdict.
    Absent,
    /// Some resolved selected GOPs carry audio packets and some do not. Unsupported for
    /// preview: never muted, skipped, or filled with synthesized silence. Ordinary encoded
    /// silence still contains audio packets and does NOT land here.
    Mixed,
}

/// Whether the SELECTED media's own codec header can initialise a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum HeaderState {
    /// Every selected source/epoch agrees on one readable header, and an init segment was built
    /// from exactly those bytes.
    Usable,
    /// No header is recorded for a selected source or epoch (fail closed: never a neighbouring
    /// recording's header and never a guessed default).
    Missing,
    /// The selected header exists but cannot be read as a codec configuration, or the init
    /// segment could not be built from it.
    Unreadable,
    /// The selection spans sources or codec epochs whose recorded headers disagree FOR THIS TRACK,
    /// so no single init segment can describe it. Decided on registered member bytes, never on
    /// epoch-id inequality: an epoch identifies the (AVC, AAC) PAIR, so an audio-only change mints
    /// a new id while the video bytes stay identical and video stays playable.
    Divergent,
    /// At least one selected record has no recorded codec-epoch assignment, or its source has no
    /// registry to read. The configuration is UNKNOWN, not known-different and not known-missing:
    /// a lost sidecar checkpoint can drop a newly minted epoch definition AND its assignment
    /// together, so an unassigned record must never be resolved to epoch zero or to any candidate
    /// whose bytes merely happen to match. Ownership that was never recorded cannot be recovered
    /// from header equality; this state reports that honestly instead of guessing.
    Unknown,
}

/// One track's header evidence from ONE (source, selection) pair. Video and audio are resolved
/// independently so a change that only touches one track can only block that track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackHeaderEvidence {
    /// Every selected record's registered epoch agrees on this member. `None` means the epochs
    /// are registered but record no member for this track (video-only media, delayed AAC).
    Agreed(Option<Vec<u8>>),
    /// Registered epochs disagree on THIS track's bytes.
    Divergent,
    /// Provenance is unknown for at least one selected record (see `HeaderState::Unknown`).
    /// This is a SUCCESSFUL read proving no ownership was recorded, so a retry reads the same.
    Unknown,
    /// This source's evidence could not be READ at this moment: a poisoned lock, a failed sidecar
    /// read, or media that left the source between resolution and evidence (a ring row evicted
    /// after its GOP was already resolved from the same guard).
    ///
    /// Deliberately NOT `Unknown`: nothing here proves ownership is absent, and the durable copy
    /// may answer on the next attempt. It maps to the retryable `HeaderState::Unreadable`.
    Unreadable,
}

/// Resolve ONE track across the distinct ASSIGNED epochs a single source's selection covers.
/// `members` holds that track's registered bytes for each distinct assigned epoch, in any order.
/// An empty slice means no assignment could be read at all, which is unknown provenance and never
/// an implicit epoch zero.
pub fn resolve_assigned_track(members: &[Option<Vec<u8>>]) -> TrackHeaderEvidence {
    let Some(first) = members.first() else {
        return TrackHeaderEvidence::Unknown;
    };
    if members.iter().any(|member| member != first) {
        return TrackHeaderEvidence::Divergent;
    }
    TrackHeaderEvidence::Agreed(first.clone())
}

/// Combine ONE track's per-source evidence into a single verdict for the whole selection.
///
/// Precedence rule: **a verdict a retry cannot change outranks one it can.** A PROVEN
/// disagreement is a fact about the selected media and comes first; unknown provenance is a
/// successful read proving no ownership was recorded, so it still stands after any retry and
/// comes second; an unreadable source is the only outcome a retry can genuinely change, so it
/// comes last. All three fail closed; none ever substitutes a global, latest, or neighbouring
/// header.
pub fn combine_track_evidence(
    parts: &[TrackHeaderEvidence],
) -> Result<Option<Vec<u8>>, HeaderState> {
    if parts.is_empty() {
        return Err(HeaderState::Unknown);
    }
    if parts.contains(&TrackHeaderEvidence::Divergent) {
        return Err(HeaderState::Divergent);
    }
    if parts.contains(&TrackHeaderEvidence::Unknown) {
        return Err(HeaderState::Unknown);
    }
    if parts.contains(&TrackHeaderEvidence::Unreadable) {
        return Err(HeaderState::Unreadable);
    }
    let mut agreed: Option<&Option<Vec<u8>>> = None;
    for part in parts {
        let TrackHeaderEvidence::Agreed(bytes) = part else {
            unreachable!("divergent, unknown and unreadable are returned above");
        };
        match agreed {
            None => agreed = Some(bytes),
            Some(established) if established == bytes => {}
            Some(_) => return Err(HeaderState::Divergent),
        }
    }
    Ok(agreed.cloned().flatten())
}
/// An init segment built from the SELECTED media's own validated header. Never from the live
/// latch, a neighbouring spool, or a guessed default codec.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitSegment {
    /// base64 fMP4 ftyp+moov.
    pub data: String,
    pub codec: String,
}

/// Read-only evidence for one requested page of a playback plan.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlaybackPlanEvidence {
    /// Resolved GOPs in REQUEST order, one entry per resolved request position. Exact selected
    /// membership: never a first..last expansion over sequences the caller excluded.
    pub items: Vec<GopEvidence>,
    /// Requested sequences that resolved to no media at all, in request order.
    pub missing: Vec<u64>,
    /// `None` when nothing resolved (the caller must treat `missing` as the failure).
    pub audio: Option<AudioLayout>,
    pub audio_header: HeaderState,
    pub video_header: HeaderState,
    /// Present only when the matching header state is `Usable`; audio only when audio is
    /// required. The caller initialises its tracks from these bytes and nothing else.
    pub video_init: Option<InitSegment>,
    pub audio_init: Option<InitSegment>,
    /// Bounded examples for an unsupported-layout message.
    pub sample_with_audio: Vec<u64>,
    pub sample_without_audio: Vec<u64>,
}

/// Bound one request. An empty selection is a caller bug, not an empty take.
pub fn validate_request(seqs: &[u64]) -> Result<(), String> {
    if seqs.is_empty() {
        return Err("A playback plan request must name at least one GOP sequence.".to_string());
    }
    if seqs.len() > MAX_PLAN_SEQS {
        return Err(format!(
            "A playback plan request is limited to {} GOP sequences ({} requested).",
            MAX_PLAN_SEQS,
            seqs.len()
        ));
    }
    Ok(())
}

/// The muxer's own audio predicate, so presence evidence and the bytes the audio endpoint
/// would produce cannot drift: an AAC raw-data packet is a non-video frame whose RTMP payload
/// carries packet type 1 (0 is the sequence header).
/// Mirrors `stitcher::fmp4::create_audio_media_segment`.
pub fn has_audio_packets(frames: &[crate::video::MediaFrame]) -> bool {
    frames
        .iter()
        .any(|f| !f.is_video && f.data.len() > 2 && f.data[1] == 0x01)
}

/// Audio layout from packet presence across the RESOLVED selection.
pub fn classify_audio(items: &[GopEvidence]) -> Option<AudioLayout> {
    if items.is_empty() {
        return None;
    }
    let with = items.iter().filter(|i| i.has_audio).count();
    Some(if with == items.len() {
        AudioLayout::Required
    } else if with == 0 {
        AudioLayout::Absent
    } else {
        AudioLayout::Mixed
    })
}

/// Turn one track's combined evidence into a wire verdict. `Ok(None)` means the selection's own
/// epochs are known and simply record no header for this track: that is MISSING, distinct from
/// unknown provenance and from a proven configuration change.
pub fn track_verdict(
    combined: Result<Option<Vec<u8>>, HeaderState>,
) -> Result<Vec<u8>, HeaderState> {
    match combined {
        Ok(Some(bytes)) => Ok(bytes),
        Ok(None) => Err(HeaderState::Missing),
        Err(state) => Err(state),
    }
}

/// Group a selection into ascending contiguous runs, so an epoch lookup covers the selected
/// records and nothing between them. `[3, 9, 40]` is three runs, never `3..=40`.
pub fn contiguous_runs(seqs: &[u64]) -> Vec<(u64, u64)> {
    let mut sorted: Vec<u64> = seqs.to_vec();
    sorted.sort_unstable();
    sorted.dedup();
    let mut runs: Vec<(u64, u64)> = Vec::new();
    for seq in sorted {
        match runs.last_mut() {
            Some((_, last)) if seq == *last + 1 => *last = seq,
            _ => runs.push((seq, seq)),
        }
    }
    runs
}

/// Assemble the response. `resolved[i]` is the outcome for `requested[i]`: `Some((duration_ms,
/// has_audio))` or `None` for unresolvable media. Request order and membership are preserved
/// exactly, including a sequence requested more than once by an assembled plan.
pub fn build(
    requested: &[u64],
    resolved: &[Option<(u64, bool)>],
    audio_header: HeaderState,
    video_header: HeaderState,
    video_init: Option<InitSegment>,
    audio_init: Option<InitSegment>,
) -> PlaybackPlanEvidence {
    let with_stored: Vec<Option<(u64, u64, bool)>> = resolved
        .iter()
        .map(|entry| entry.map(|(dur, audio)| (dur, dur, audio)))
        .collect();
    build_with_stored(
        requested,
        &with_stored,
        audio_header,
        video_header,
        video_init,
        audio_init,
    )
}

/// Assemble the response when real playback durations and stored disk durations differ (older
/// recordings whose stored GOP length left out the last picture).
pub fn build_with_stored(
    requested: &[u64],
    resolved: &[Option<(u64, u64, bool)>],
    audio_header: HeaderState,
    video_header: HeaderState,
    video_init: Option<InitSegment>,
    audio_init: Option<InitSegment>,
) -> PlaybackPlanEvidence {
    let mut items = Vec::new();
    let mut missing = Vec::new();
    let mut sample_with_audio = Vec::new();
    let mut sample_without_audio = Vec::new();

    for (i, &seq) in requested.iter().enumerate() {
        match resolved.get(i).copied().flatten() {
            Some((duration_ms, stored_duration_ms, has_audio)) => {
                if has_audio {
                    if sample_with_audio.len() < SAMPLE_LIMIT {
                        sample_with_audio.push(seq);
                    }
                } else if sample_without_audio.len() < SAMPLE_LIMIT {
                    sample_without_audio.push(seq);
                }
                items.push(GopEvidence {
                    seq,
                    duration_ms,
                    stored_duration_ms,
                    has_audio,
                });
            }
            None => missing.push(seq),
        }
    }

    let audio = classify_audio(&items);
    PlaybackPlanEvidence {
        items,
        missing,
        audio,
        audio_header,
        video_header,
        // An init segment only ever travels with a usable verdict: a caller can never mistake a
        // missing/divergent header for a playable track.
        video_init: video_init.filter(|_| video_header == HeaderState::Usable),
        audio_init: audio_init.filter(|_| {
            audio_header == HeaderState::Usable && audio == Some(AudioLayout::Required)
        }),
        sample_with_audio,
        sample_without_audio,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::MediaFrame;

    fn frame(is_video: bool, packet_type: u8) -> MediaFrame {
        MediaFrame {
            data: vec![0xAF, packet_type, 0x21, 0x00],
            timestamp_ms: 0,
            is_video,
        }
    }

    fn aac_header(sample_rate_idx: u8) -> Vec<u8> {
        // RTMP AAC sequence header: [af 00] + AudioSpecificConfig(AOT 2, idx, 2ch)
        let cfg0 = 0x10 | (sample_rate_idx >> 1);
        let cfg1 = ((sample_rate_idx & 1) << 7) | 0x10;
        vec![0xAF, 0x00, cfg0, cfg1]
    }

    #[test]
    fn request_bounds_reject_empty_and_oversize() {
        assert!(validate_request(&[]).is_err());
        assert!(validate_request(&[7]).is_ok());
        let ok: Vec<u64> = (0..MAX_PLAN_SEQS as u64).collect();
        assert!(validate_request(&ok).is_ok());
        let over: Vec<u64> = (0..=MAX_PLAN_SEQS as u64).collect();
        let err = validate_request(&over).unwrap_err();
        assert!(err.contains("5000"), "{err}");
    }

    #[test]
    fn audio_packets_need_a_raw_data_frame_not_a_sequence_header() {
        // Sequence header only (packet type 0) is configuration, not audio media.
        assert!(!has_audio_packets(&[frame(false, 0x00)]));
        assert!(has_audio_packets(&[frame(false, 0x01)]));
        // Video frames never count, and a short payload is not a decodable packet.
        assert!(!has_audio_packets(&[frame(true, 0x01)]));
        assert!(!has_audio_packets(&[MediaFrame {
            data: vec![0xAF],
            timestamp_ms: 0,
            is_video: false,
        }]));
        assert!(!has_audio_packets(&[]));
        // Ordinary encoded silence is still a packet: this is NOT a mixed layout input.
        assert!(has_audio_packets(&[frame(true, 0x01), frame(false, 0x01)]));
    }

    #[test]
    fn frameless_gops_are_evidence_not_missing_media() {
        let requested = [10, 11, 12];
        let resolved = [Some((500, false)), None, Some((500, false))];
        let ev = build(
            &requested,
            &resolved,
            HeaderState::Missing,
            HeaderState::Usable,
            None,
            None,
        );
        assert_eq!(
            ev.items.iter().map(|i| i.seq).collect::<Vec<_>>(),
            vec![10, 12]
        );
        assert_eq!(ev.missing, vec![11]);
        // Resolved-but-frameless stays distinguishable from unresolvable media.
        assert_eq!(ev.audio, Some(AudioLayout::Absent));
    }

    #[test]
    fn audio_layout_is_required_absent_or_mixed() {
        let req = [1, 2, 3];
        let all = [Some((100, true)); 3];
        let none = [Some((100, false)); 3];
        let some = [Some((100, true)), Some((100, false)), Some((100, true))];
        let h = HeaderState::Usable;
        assert_eq!(
            build(&req, &all, h, h, None, None).audio,
            Some(AudioLayout::Required)
        );
        assert_eq!(
            build(&req, &none, h, h, None, None).audio,
            Some(AudioLayout::Absent)
        );
        let mixed = build(&req, &some, h, h, None, None);
        assert_eq!(mixed.audio, Some(AudioLayout::Mixed));
        assert_eq!(mixed.sample_with_audio, vec![1, 3]);
        assert_eq!(mixed.sample_without_audio, vec![2]);
        // Nothing resolved: the caller must fail on `missing`, not guess a layout.
        assert_eq!(
            build(&req, &[None, None, None], h, h, None, None).audio,
            None
        );
    }

    #[test]
    fn exact_request_membership_and_order_are_preserved() {
        // An assembled plan selects non-contiguous sequences and may repeat one; excluded
        // sequences between them must never appear.
        let requested = [40, 9, 9];
        let resolved = [Some((300, true)), Some((200, true)), Some((200, true))];
        let ev = build(
            &requested,
            &resolved,
            HeaderState::Usable,
            HeaderState::Usable,
            None,
            None,
        );
        assert_eq!(
            ev.items.iter().map(|i| i.seq).collect::<Vec<_>>(),
            vec![40, 9, 9]
        );
        assert_eq!(ev.items[0].duration_ms, 300);
    }

    #[test]
    fn samples_are_bounded() {
        let requested: Vec<u64> = (0..50).collect();
        let resolved: Vec<Option<(u64, bool)>> = (0..50).map(|i| Some((10, i % 2 == 0))).collect();
        let ev = build(
            &requested,
            &resolved,
            HeaderState::Usable,
            HeaderState::Usable,
            None,
            None,
        );
        assert_eq!(ev.sample_with_audio.len(), SAMPLE_LIMIT);
        assert_eq!(ev.sample_without_audio.len(), SAMPLE_LIMIT);
    }

    #[test]
    fn only_the_selection_s_own_header_initialises_a_track() {
        let selection = aac_header(3); // the archived spool this take came from
        let newest = aac_header(4); // a later, unselected recording's configuration
        let agreed = |b: &Vec<u8>| TrackHeaderEvidence::Agreed(Some(b.clone()));

        // The selection's own header is what an init is built from; a newer unrelated header
        // present elsewhere is simply not consulted.
        assert_eq!(
            combine_track_evidence(&[agreed(&selection)]),
            Ok(Some(selection.clone()))
        );
        assert_eq!(
            combine_track_evidence(&[agreed(&selection), agreed(&selection)]),
            Ok(Some(selection.clone()))
        );
        // Two selected sources that disagree on THIS track: no single init can describe them.
        assert_eq!(
            combine_track_evidence(&[agreed(&selection), agreed(&newest)]),
            Err(HeaderState::Divergent)
        );
        // Known epochs that simply record no member for this track are MISSING, not unknown.
        assert_eq!(
            track_verdict(combine_track_evidence(&[TrackHeaderEvidence::Agreed(None)])),
            Err(HeaderState::Missing)
        );
        // Nothing answered at all is unknown provenance, never missing and never epoch zero.
        assert_eq!(combine_track_evidence(&[]), Err(HeaderState::Unknown));
        // Present but not a readable configuration (the caller maps the builder's error).
        assert!(crate::stitcher::fmp4::parse_aac_config(&[0xAF]).is_err());
        assert!(crate::stitcher::fmp4::parse_aac_config(&selection).is_ok());
    }

    #[test]
    fn an_excluded_epoch_between_selected_records_is_never_queried() {
        // An assembled selection of [3, 9, 40] asks about exactly those records, so a GOP at 20
        // in another codec epoch cannot make the selection look divergent.
        assert_eq!(contiguous_runs(&[3, 9, 40]), vec![(3, 3), (9, 9), (40, 40)]);
        // A simple take is one run; repeats and request order do not change the runs.
        assert_eq!(contiguous_runs(&[7, 8, 9, 10]), vec![(7, 10)]);
        assert_eq!(
            contiguous_runs(&[40, 9, 9, 3, 4]),
            vec![(3, 4), (9, 9), (40, 40)]
        );
        assert_eq!(contiguous_runs(&[]), vec![]);
    }

    #[test]
    fn an_audio_only_change_never_diverges_video() {
        // Two ASSIGNED epochs: the encoder changed its AAC configuration and kept AVC identical.
        // The epoch IDs differ, but an epoch identifies the PAIR, so only audio may be blocked.
        let avc = vec![0x17, 0x00, 0x00, 0x00, 0x00, 0x01, 0x64, 0x00, 0x1F];
        let aac_a = aac_header(3);
        let aac_b = aac_header(4);

        let video = resolve_assigned_track(&[Some(avc.clone()), Some(avc.clone())]);
        assert_eq!(video, TrackHeaderEvidence::Agreed(Some(avc.clone())));
        assert_eq!(combine_track_evidence(&[video]), Ok(Some(avc)));

        let audio = resolve_assigned_track(&[Some(aac_a), Some(aac_b)]);
        assert_eq!(audio, TrackHeaderEvidence::Divergent);
        assert_eq!(
            combine_track_evidence(&[audio]),
            Err(HeaderState::Divergent)
        );
    }

    /// Precedence: a verdict retrying cannot change outranks one it can. An unreadable source
    /// alone is retryable; paired with a settled verdict, the settled one is reported, because a
    /// retry would produce that same answer anyway.
    #[test]
    fn an_unreadable_source_is_retryable_but_never_outranks_a_settled_verdict() {
        let avc = vec![0x17, 0x00, 0x00, 0x00, 0x00, 0x01, 0x64, 0x00, 0x1F];
        let agreed = TrackHeaderEvidence::Agreed(Some(avc));
        assert_eq!(
            combine_track_evidence(&[TrackHeaderEvidence::Unreadable]),
            Err(HeaderState::Unreadable)
        );
        // A readable source cannot speak for one that was not read.
        assert_eq!(
            combine_track_evidence(&[agreed.clone(), TrackHeaderEvidence::Unreadable]),
            Err(HeaderState::Unreadable)
        );
        assert_eq!(
            combine_track_evidence(&[
                TrackHeaderEvidence::Unknown,
                TrackHeaderEvidence::Unreadable
            ]),
            Err(HeaderState::Unknown)
        );
        assert_eq!(
            combine_track_evidence(&[
                TrackHeaderEvidence::Divergent,
                TrackHeaderEvidence::Unreadable
            ]),
            Err(HeaderState::Divergent)
        );
    }

    #[test]
    fn a_true_video_change_still_blocks_video() {
        let one = vec![0x17, 0x00, 0x00, 0x00, 0x00, 0x01, 0x64, 0x00, 0x1F];
        let two = vec![0x17, 0x00, 0x00, 0x00, 0x00, 0x01, 0x4D, 0x00, 0x28];
        assert_eq!(
            resolve_assigned_track(&[Some(one), Some(two)]),
            TrackHeaderEvidence::Divergent
        );
    }

    #[test]
    fn unknown_provenance_is_never_resolved_to_a_candidate_header() {
        let avc = vec![0x17, 0x00, 0x00, 0x00, 0x00, 0x01, 0x64, 0x00, 0x1F];
        // An unassigned record beside an assigned one: byte equality of the candidate epoch does
        // NOT authorize claiming it owns the unassigned bytes.
        let parts = [
            TrackHeaderEvidence::Agreed(Some(avc.clone())),
            TrackHeaderEvidence::Unknown,
        ];
        assert_eq!(combine_track_evidence(&parts), Err(HeaderState::Unknown));
        // No assignment readable anywhere is unknown, not epoch zero.
        assert_eq!(resolve_assigned_track(&[]), TrackHeaderEvidence::Unknown);
        // A proven disagreement is a fact about the media and outranks absent metadata.
        let both = [TrackHeaderEvidence::Unknown, TrackHeaderEvidence::Divergent];
        assert_eq!(combine_track_evidence(&both), Err(HeaderState::Divergent));
    }

    #[test]
    fn an_init_never_travels_with_an_unknown_header() {
        let requested = [1, 2];
        let resolved = [Some((100, true)); 2];
        let video = InitSegment {
            data: "dgAA".into(),
            codec: "avc1.640028".into(),
        };
        let audio = InitSegment {
            data: "YQAA".into(),
            codec: "mp4a.40.2".into(),
        };
        let ev = build(
            &requested,
            &resolved,
            HeaderState::Unknown,
            HeaderState::Unknown,
            Some(video),
            Some(audio),
        );
        assert_eq!(ev.video_init, None);
        assert_eq!(ev.audio_init, None);
        // The new state serializes as its own wire tag, distinct from every other verdict.
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains("\"videoHeader\":\"unknown\""), "{json}");
    }

    #[test]
    fn an_init_never_travels_with_an_unusable_header() {
        let requested = [1, 2];
        let resolved = [Some((100, true)); 2];
        let video = InitSegment {
            data: "dgAA".into(),
            codec: "avc1.640028".into(),
        };
        let audio = InitSegment {
            data: "YQAA".into(),
            codec: "mp4a.40.2".into(),
        };
        let ok = build(
            &requested,
            &resolved,
            HeaderState::Usable,
            HeaderState::Usable,
            Some(video.clone()),
            Some(audio.clone()),
        );
        assert_eq!(
            ok.video_init.as_ref().map(|i| i.codec.as_str()),
            Some("avc1.640028")
        );
        assert_eq!(ok.audio_init, Some(audio.clone()));
        // A divergent/missing verdict strips the bytes: no caller can initialise from them.
        let bad = build(
            &requested,
            &resolved,
            HeaderState::Missing,
            HeaderState::Divergent,
            Some(video),
            Some(audio),
        );
        assert_eq!(bad.video_init, None);
        assert_eq!(bad.audio_init, None);
    }

    #[test]
    fn header_evidence_does_not_change_the_audio_layout_verdict() {
        // A stale AAC config lying around must not turn a video-only selection into audio.
        let req = [1, 2];
        let none = [Some((100, false)); 2];
        let init = InitSegment {
            data: "AAAA".into(),
            codec: "mp4a.40.2".into(),
        };
        let ev = build(
            &req,
            &none,
            HeaderState::Usable,
            HeaderState::Usable,
            None,
            Some(init),
        );
        assert_eq!(ev.audio, Some(AudioLayout::Absent));
        // A usable AAC header on video-only media never travels as an audio init: no empty
        // audio SourceBuffer can be opened from a stale configuration.
        assert_eq!(ev.audio_init, None);
    }
}
