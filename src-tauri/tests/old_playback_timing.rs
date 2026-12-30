use retakeforge::buffer::SourceId;
use retakeforge::stitcher::clock::{
    real_length_ms, real_lengths_ms, GopOrigin, GopTimes, OutputClock, RecordedIn,
};
use retakeforge::stitcher::fmp4::{
    audio_slot_ticks, create_audio_media_segment, create_media_segment_lasting,
};
use retakeforge::video::{Gop, MediaFrame};
use std::time::Duration;

#[derive(Clone, Copy)]
struct StreamSpec {
    rate: (u64, u64),
    sample_rate: u32,
    group_frames: u64,
    b_frames: bool,
}

impl StreamSpec {
    fn picture_ms(&self, n: u64) -> u64 {
        (n * 1000 * self.rate.1 + self.rate.0 / 2) / self.rate.0
    }

    fn make_gop(
        &self,
        first_frame: u64,
        frame_count: u64,
        old_stored: bool,
        next_start_ms: Option<u64>,
    ) -> Gop {
        let start = self.picture_ms(first_frame);
        let end = next_start_ms.unwrap_or_else(|| self.picture_ms(first_frame + frame_count));
        let mut frames: Vec<MediaFrame> = (first_frame..first_frame + frame_count)
            .map(|n| {
                let cts = if self.b_frames { 67u8 } else { 0u8 };
                MediaFrame {
                    data: vec![
                        if n == first_frame { 0x17 } else { 0x27 },
                        1,
                        0,
                        0,
                        cts,
                        0,
                        0,
                        0,
                        2,
                        0x65,
                        n as u8,
                    ],
                    timestamp_ms: self.picture_ms(n) as u32,
                    is_video: true,
                }
            })
            .collect();

        let sr = u64::from(self.sample_rate);
        let first_a = (start * sr).div_ceil(1_024_000);
        for k in first_a.. {
            let ms = k * 1_024_000 / sr;
            if ms >= end {
                break;
            }
            frames.push(MediaFrame {
                data: vec![0xAF, 1, 0x21, 0x00, 0x49],
                timestamp_ms: ms as u32,
                is_video: false,
            });
        }
        frames.sort_by_key(|f| f.timestamp_ms);

        let mut gop = Gop::new(
            Duration::from_millis(start),
            Duration::from_millis(start),
            Duration::from_millis(end - start),
        );
        gop.frames = frames;
        if old_stored {
            gop.duration = gop.first_to_last_picture();
        }
        gop
    }

    fn chain(&self, count: u64, old_stored: bool) -> Vec<Gop> {
        (0..count)
            .map(|g| self.make_gop(g * self.group_frames, self.group_frames, old_stored, None))
            .collect()
    }
}

/// Parse `(tfdt, sum_trun_sample_durations)` directly from a bare `moof` + `mdat` fMP4 fragment.
fn parse_moof_span(frag: &[u8]) -> (u64, u64) {
    let mut tfdt = None;
    let mut sum_dur = 0u64;

    fn walk(buf: &[u8], tfdt: &mut Option<u64>, sum_dur: &mut u64) {
        let mut pos = 0;
        while pos + 8 <= buf.len() {
            let size = u32::from_be_bytes(buf[pos..pos + 4].try_into().unwrap()) as usize;
            let kind = &buf[pos + 4..pos + 8];
            assert!(
                size >= 8 && pos + size <= buf.len(),
                "malformed box {kind:?}"
            );
            let body = &buf[pos + 8..pos + size];
            match kind {
                b"moof" | b"traf" => walk(body, tfdt, sum_dur),
                b"tfdt" => {
                    let version = body[0];
                    *tfdt = Some(if version == 1 {
                        u64::from_be_bytes(body[4..12].try_into().unwrap())
                    } else {
                        u64::from(u32::from_be_bytes(body[4..8].try_into().unwrap()))
                    });
                }
                b"trun" => {
                    let flags = u32::from_be_bytes([0, body[1], body[2], body[3]]);
                    let count = u32::from_be_bytes(body[4..8].try_into().unwrap()) as usize;
                    let mut p = 8;
                    if flags & 0x001 != 0 {
                        p += 4;
                    }
                    if flags & 0x004 != 0 {
                        p += 4;
                    }
                    for _ in 0..count {
                        if flags & 0x100 != 0 {
                            *sum_dur +=
                                u64::from(u32::from_be_bytes(body[p..p + 4].try_into().unwrap()));
                            p += 4;
                        }
                        if flags & 0x200 != 0 {
                            p += 4;
                        }
                        if flags & 0x400 != 0 {
                            p += 4;
                        }
                        if flags & 0x800 != 0 {
                            p += 4;
                        }
                    }
                }
                _ => {}
            }
            pos += size;
        }
    }

    walk(frag, &mut tfdt, &mut sum_dur);
    (tfdt.expect("missing tfdt"), sum_dur)
}

fn first_audio_ms(gop: &Gop) -> u64 {
    gop.frames
        .iter()
        .find(|f| !f.is_video && f.data.len() > 2 && f.data[1] == 0x01)
        .map(|f| u64::from(f.timestamp_ms))
        .unwrap_or_else(|| gop.pts.as_millis() as u64)
}

fn assert_fragment_chain_clean(gops: &[Gop], sample_rate: u32, label: &str) {
    let times: Vec<GopTimes> = gops.iter().map(GopTimes::of).collect();
    let slots = real_lengths_ms(&times, |a, b| a + 1 == b);
    assert_eq!(slots.len(), gops.len());

    let mut base_ms = 0u64;
    let mut bases = Vec::with_capacity(gops.len());
    for &s in &slots {
        assert!(s > 0, "{label}: zero slot");
        bases.push(base_ms);
        base_ms += s;
    }

    let mut video_spans = Vec::new();
    let mut audio_spans = Vec::new();

    for (i, gop) in gops.iter().enumerate() {
        let slot_ms = slots[i];
        let pts_ms = gop.pts.as_millis() as u64;
        let b = bases[i];

        let v_frag =
            create_media_segment_lasting(&gop.frames, (i + 1) as u32, b * 90, slot_ms).unwrap();
        let (v_bdt, v_dur) = parse_moof_span(&v_frag);
        assert_eq!(v_bdt, b * 90, "{label} gop {i}: video tfdt mismatch");
        assert_eq!(
            v_bdt + v_dur,
            (b + slot_ms) * 90,
            "{label} gop {i}: video fragment must fill slot exactly without overlap or hole"
        );
        video_spans.push((v_bdt, v_bdt + v_dur));

        let fa = first_audio_ms(gop);
        let skew = fa as i64 - pts_ms as i64;
        let a_bdt_in = (b as i64 + skew).max(0) as u64 * u64::from(sample_rate) / 1000;
        let budget = audio_slot_ticks(slot_ms, pts_ms, fa, sample_rate);
        let a_frag = create_audio_media_segment(
            &gop.frames,
            (i + 1) as u32,
            a_bdt_in,
            sample_rate,
            Some(budget),
        )
        .unwrap();
        if !a_frag.is_empty() {
            let (a_bdt, a_dur) = parse_moof_span(&a_frag);
            let slot_end_ticks = (b + slot_ms) * u64::from(sample_rate) / 1000;
            assert!(
                a_bdt + a_dur <= slot_end_ticks + 1,
                "{label} gop {i}: audio end {} exceeded slot end {}",
                a_bdt + a_dur,
                slot_end_ticks
            );
            audio_spans.push((i, a_bdt, a_bdt + a_dur));
        }
    }

    for pair in video_spans.windows(2) {
        assert_eq!(pair[0].1, pair[1].0, "{label}: video overlap or hole");
    }
    let max_hole_ticks = u64::from(sample_rate) * 30 / 1000; // <= 30ms (~1 AAC packet)
    for pair in audio_spans.windows(2) {
        let (i0, _, end0) = pair[0];
        let (i1, start1, _) = pair[1];
        assert!(
            end0 <= start1,
            "{label}: audio overlap between gop {i0} (end={end0}) and gop {i1} (start={start1})"
        );
        if i1 == i0 + 1 {
            assert!(
                start1 - end0 <= max_hole_ticks,
                "{label}: audio hole {} ticks between gop {i0} and {i1}",
                start1 - end0
            );
        }
    }
}

#[test]
fn old_recordings_fragments_follow_without_overlap_or_hole() {
    let specs = [
        (
            "25fps-48k",
            StreamSpec {
                rate: (25, 1),
                sample_rate: 48_000,
                group_frames: 25,
                b_frames: false,
            },
        ),
        (
            "29.97fps-48k",
            StreamSpec {
                rate: (30_000, 1001),
                sample_rate: 48_000,
                group_frames: 30,
                b_frames: false,
            },
        ),
        (
            "30fps-48k-skew-wrap",
            StreamSpec {
                rate: (30, 1),
                sample_rate: 48_000,
                group_frames: 30,
                b_frames: false,
            },
        ),
        (
            "30fps-44.1k-bframes",
            StreamSpec {
                rate: (30, 1),
                sample_rate: 44_100,
                group_frames: 30,
                b_frames: true,
            },
        ),
        (
            "50fps-48k",
            StreamSpec {
                rate: (50, 1),
                sample_rate: 48_000,
                group_frames: 50,
                b_frames: false,
            },
        ),
        (
            "60fps-48k-bframes",
            StreamSpec {
                rate: (60, 1),
                sample_rate: 48_000,
                group_frames: 60,
                b_frames: true,
            },
        ),
    ];

    for (name, spec) in specs {
        let old_gops = spec.chain(15, true);
        // Stored duration on disk is strictly shorter than real duration for every old GOP.
        assert!(
            old_gops[0].duration.as_millis() < 1000,
            "{name}: expected old stored duration < 1000ms, got {}",
            old_gops[0].duration.as_millis()
        );
        assert_fragment_chain_clean(&old_gops, spec.sample_rate, name);

        // New recordings stay identical and clean too.
        let new_gops = spec.chain(15, false);
        assert_fragment_chain_clean(&new_gops, spec.sample_rate, &format!("{name}-new"));
    }
}

#[test]
fn old_edge_cases_one_picture_stop_cutoff_and_real_gap() {
    // 1. Cut off by Stop: 12-frame final GOP + 1-picture final GOP (stored as 2000 ms in alpha.16..18).
    let spec25 = StreamSpec {
        rate: (25, 1),
        sample_rate: 48_000,
        group_frames: 25,
        b_frames: false,
    };
    let mut gops = spec25.chain(4, true);
    let partial = spec25.make_gop(100, 12, true, None);
    let lone = spec25.make_gop(112, 1, true, None);
    assert_eq!(lone.duration, Duration::from_millis(2000));
    gops.push(partial);
    gops.push(lone);

    let times: Vec<GopTimes> = gops.iter().map(GopTimes::of).collect();
    let slots = real_lengths_ms(&times, |a, b| a + 1 == b);
    assert_eq!(slots, vec![1000, 1000, 1000, 1000, 480, 40]);
    assert_fragment_chain_clean(&gops, 48_000, "25fps-partial-and-lone");

    // 2. Interior 1-picture GOP in a 60fps stream (stored 2000 ms) must take its 17 ms distance, not 2000 ms.
    let spec60 = StreamSpec {
        rate: (60, 1),
        sample_rate: 48_000,
        group_frames: 60,
        b_frames: false,
    };
    let mut g60 = vec![
        spec60.make_gop(0, 60, true, None),
        spec60.make_gop(60, 1, true, None),
        spec60.make_gop(61, 60, true, None),
    ];
    let t60: Vec<GopTimes> = g60.iter().map(GopTimes::of).collect();
    let s60 = real_lengths_ms(&t60, |a, b| a + 1 == b);
    assert_eq!(s60, vec![1000, 17, 1000]);
    assert_fragment_chain_clean(&g60, 48_000, "60fps-interior-lone");

    // 3. Real 5-second pause between two old GOPs must NOT be swallowed into the first GOP's length.
    let g_before = spec25.make_gop(0, 25, true, None);
    let g_after = spec25.make_gop(150, 25, true, None); // starts at 6000 ms (5s gap)
    let gap_times = vec![GopTimes::of(&g_before), GopTimes::of(&g_after)];
    let gap_slots = real_lengths_ms(&gap_times, |a, b| a + 1 == b);
    assert_eq!(gap_slots, vec![1000, 1000]);
    assert_fragment_chain_clean(&[g_before, g_after], 48_000, "25fps-real-gap");

    // 4. Different source breaks continuity even when timestamps happen to be consecutive.
    g60[1] = spec60.make_gop(60, 1, true, None);
    let split_times: Vec<GopTimes> = g60.iter().map(GopTimes::of).collect();
    let split_slots = real_lengths_ms(&split_times, |_a, _b| false);
    assert_eq!(split_slots[0], 1000);
    assert_eq!(split_slots[1], 17); // learned 17ms picture_hint from g60[0]!
    assert_eq!(split_slots[2], 1000);
    assert_eq!(real_length_ms(&GopTimes::of(&g60[0])), 1000);
}

#[test]
fn old_playback_plan_matches_export_clock_and_marks() {
    let spec = StreamSpec {
        rate: (30, 1),
        sample_rate: 48_000,
        group_frames: 30,
        b_frames: false,
    };
    let old_gops = spec.chain(12, true);
    let times: Vec<GopTimes> = old_gops.iter().map(GopTimes::of).collect();
    let slots = real_lengths_ms(&times, |a, b| a + 1 == b);
    let origins: Vec<GopOrigin> = (0..12)
        .map(|seq| GopOrigin {
            take: 0,
            source: RecordedIn::Session(SourceId::from_u128(1).unwrap()),
            seq,
        })
        .collect();
    let clock = OutputClock::new(&old_gops, &origins);

    let mut base = 0u64;
    for (i, &slot) in slots.iter().enumerate() {
        assert_eq!(
            base,
            clock.file_ms(i, 0),
            "gop {i} playback base must match export chapter clock"
        );
        base += slot;
    }
    assert_eq!(base, 12_000);
    assert!((12_000..=12_025).contains(&clock.end_ms()));
}
