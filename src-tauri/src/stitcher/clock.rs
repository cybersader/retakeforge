//! The time axis of an exported file. Packets and chapters both take their times from here, so a
//! chapter cannot disagree with the picture it names.

use crate::buffer::SourceId;
use crate::video::{ms_since, Gop, GopShape, MediaFrame};

/// The first packet of the FLV. The sequence headers sit at 0.
const FIRST_PACKET_MS: i64 = 1;
/// What older recordings stored as the length of a group with one picture.
const OLD_LONE_PICTURE_MS: i64 = 2000;

/// The recording a group comes from. Old recordings have no name, only a place in the list of
/// files that were open during this export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordedIn {
    Session(SourceId),
    Unnamed(usize),
}

/// Where a group of the export was recorded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GopOrigin {
    /// Position of its Take in the cut.
    pub take: usize,
    pub source: RecordedIn,
    pub seq: u64,
}

impl GopOrigin {
    /// Only neighbours in the same Take and the same recording can be continuous. Timestamps
    /// cannot tell: the clock of another stream may happen to fit.
    fn continues_in(&self, next: &Self) -> bool {
        self.take == next.take
            && self.source == next.source
            && self.seq.checked_add(1) == Some(next.seq)
    }
}

/// What the clock has to know of a group. The payload can stay on the disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GopTimes {
    pub length_ms: i64,
    pub shape: Option<GopShape>,
}

impl GopTimes {
    /// Of a group whose payloads may be cut after their first five bytes.
    pub fn of(gop: &Gop) -> Self {
        Self {
            length_ms: gop.duration.as_millis() as i64,
            shape: GopShape::of(&gop.frames),
        }
    }
}

struct Placed {
    /// Time of the earliest packet in the FLV.
    earliest: i64,
    /// Time of the first picture's packet in the FLV.
    start: i64,
    /// Same moment as seen in the finished file.
    shown: i64,
    last_picture: i64,
    stamp: u32,
    /// It does not follow on from the group before it.
    begins_part: bool,
    /// Time of its first sound packet.
    sound: Option<i64>,
    next_sound: Option<(i64, bool)>,
    part_end: i64,
}

/// Sound that begins this much before its first picture is kept, and the picture before it stands so
/// long. Less than this is the usual lead of a sender.
const SOUND_ALONE_MS: i64 = 250;

/// Places every group of an export.
///
/// Groups that follow on keep the distance they were recorded with. At a join the next group
/// starts where the last picture ends, so the pictures follow each other without a hole. Where the
/// sound packets go, [`SoundTrack`](super::sound::SoundTrack) decides. Here each has the time that
/// belongs to its picture.
pub struct OutputClock {
    gops: Vec<Placed>,
    first_picture: i64,
    end: i64,
}

impl OutputClock {
    /// `origins` has one entry per group.
    pub fn new(gops: &[Gop], origins: &[GopOrigin]) -> Self {
        let times: Vec<_> = gops.iter().map(GopTimes::of).collect();
        Self::from_times(&times, origins)
    }

    pub fn from_times(gops: &[GopTimes], origins: &[GopOrigin]) -> Self {
        assert_eq!(gops.len(), origins.len());
        let mut placed: Vec<Placed> = Vec::with_capacity(gops.len());
        let mut previous: Option<(usize, GopShape)> = None;
        // Where the last group ends: its packets, its pictures as shown, and its sound.
        let (mut end, mut shown_end) = (FIRST_PACKET_MS, FIRST_PACKET_MS);
        let mut sound_end = FIRST_PACKET_MS;
        let mut lone_picture = None;
        let mut origin = i64::MAX;
        let mut first_picture = None;
        let mut file_end = 0;
        for (i, gop) in gops.iter().enumerate() {
            let Some(shape) = gop.shape else {
                // Older recordings hold codec headers as a group of their own.
                placed.push(Placed {
                    earliest: end,
                    start: end,
                    shown: end,
                    last_picture: 0,
                    stamp: 0,
                    begins_part: false,
                    sound: None,
                    next_sound: None,
                    part_end: i64::MAX,
                });
                continue;
            };
            let mut begins_part = true;
            let start = match previous {
                None => FIRST_PACKET_MS - shape.first_packet,
                Some((before, earlier)) => {
                    let distance = origins[before]
                        .continues_in(&origins[i])
                        .then(|| distance_to_next(&gops[before], &earlier, shape.start))
                        .flatten();
                    match distance {
                        Some(distance) => {
                            begins_part = false;
                            lone_picture = earlier.picture_hint(distance).or(lone_picture);
                            placed[before].start + distance
                        }
                        None => {
                            // After the last shown picture, which B-frames show later than its
                            // packet, and never before the packets of the group in front.
                            let pictures = end.max(shown_end - shape.first_shown);
                            let start = match shape.audio.map(|(first, ..)| sound_end - first) {
                                Some(sound) if sound > pictures + SOUND_ALONE_MS => sound,
                                _ => pictures,
                            };
                            // What reaches beyond the join is left out.
                            sound_end = sound_end.min(start);
                            start
                        }
                    }
                }
            };
            if let Some((_, last, length)) = shape.audio {
                sound_end = sound_end.max(start + last + length);
            }
            let length = length_of(gop, &shape, lone_picture);
            let last_length = shape
                .last_picture_ms()
                .or(lone_picture)
                .unwrap_or(length - shape.last_picture)
                .min(length - shape.last_picture);
            end = start + length;
            shown_end = start + (shape.first_shown + length).max(shape.last_shown + last_length);
            // Nothing holds the last picture of a file longer than usual, except its sound.
            file_end = (start + shape.last_shown + last_length).max(sound_end);
            origin = origin.min(start + shape.first_presented);
            first_picture.get_or_insert(start + shape.first_shown);
            placed.push(Placed {
                earliest: start + shape.first_packet,
                start,
                shown: start + shape.first_shown,
                last_picture: shape.last_picture,
                stamp: shape.start,
                begins_part,
                sound: shape.audio.map(|(first, ..)| start + first),
                next_sound: None,
                part_end: i64::MAX,
            });
            previous = Some((i, shape));
        }
        // FFmpeg and both built-in exporters move the earliest packet of the file to 0.
        let origin = if origin == i64::MAX { 0 } else { origin };
        let (mut next_sound, mut part_end) = (None, i64::MAX);
        for gop in placed.iter_mut().rev() {
            gop.shown -= origin;
            gop.next_sound = next_sound;
            gop.part_end = part_end;
            if let Some(sound) = gop.sound {
                next_sound = Some((sound, false));
            }
            if gop.begins_part {
                next_sound = next_sound.map(|(sound, _)| (sound, true));
                part_end = gop.start;
            }
        }
        Self {
            gops: placed,
            first_picture: first_picture.unwrap_or(FIRST_PACKET_MS),
            end: file_end - origin,
        }
    }

    /// Times of the packets of one group in the FLV handed to the exporter. Codec headers have no
    /// time of their own and take the one of the packet before them.
    pub fn packet_times<'a>(
        &'a self,
        gop: usize,
        frames: &'a [MediaFrame],
    ) -> impl Iterator<Item = u32> + 'a {
        let placed = &self.gops[gop];
        let mut last = placed.start;
        frames.iter().map(move |frame| {
            if frame.is_media() {
                last = placed.start + ms_since(placed.stamp, frame.timestamp_ms);
            }
            last.max(0) as u32
        })
    }

    /// Whether a join lies before this group.
    pub fn begins_part(&self, gop: usize) -> bool {
        self.gops[gop].begins_part
    }

    /// Where the pictures of the part with this group end in the FLV.
    pub fn part_end(&self, gop: usize) -> i64 {
        self.gops[gop].part_end
    }

    /// The first sound of the file and the moment at which its first picture is shown, both in the
    /// FLV. B-frames are shown later than their packet.
    pub fn first_sound(&self) -> Option<(i64, i64)> {
        let sound = self.gops.iter().find_map(|gop| gop.sound)?;
        Some((sound, self.first_picture))
    }

    /// The first sound after this group, and whether a join lies before it.
    pub fn next_sound(&self, gop: usize) -> Option<(i64, bool)> {
        self.gops[gop].next_sound
    }

    pub fn len(&self) -> usize {
        self.gops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.gops.is_empty()
    }

    /// No packet of this group comes before this time in the FLV.
    pub fn earliest_ms(&self, gop: usize) -> u32 {
        self.gops[gop].earliest.max(0) as u32
    }

    /// Time in the finished file, `offset_ms` after the first picture of a group, but not after
    /// the start of its last picture. The very first one is 0 even if sound begins a moment before
    /// the picture, because the first chapter has to start with the file.
    pub fn file_ms(&self, gop: usize, offset_ms: u64) -> u64 {
        let placed = &self.gops[gop];
        let offset = i64::try_from(offset_ms)
            .unwrap_or(i64::MAX)
            .min(placed.last_picture);
        if gop == 0 && offset == 0 {
            return 0;
        }
        (placed.shown + offset).max(0) as u64
    }

    /// The end of the file: of its last picture, or of its sound if that is later.
    pub fn end_ms(&self) -> u64 {
        self.end.max(0) as u64
    }
}

/// A length measured up to the next keyframe is longer than the distance between the first and
/// the last picture. Older recordings stored exactly that distance.
fn knows_its_end(gop: &GopTimes, shape: &GopShape) -> bool {
    shape.pictures > 1 && gop.length_ms > shape.last_picture
}

/// For two groups recorded one after the other.
fn distance_to_next(gop: &GopTimes, shape: &GopShape, next_start: u32) -> Option<i64> {
    let distance = ms_since(shape.start, next_start);
    if knows_its_end(gop, shape) {
        // Any other distance is a pause or an interruption.
        return (distance == gop.length_ms).then_some(distance);
    }
    shape.follows_on(next_start)
}

fn length_of(gop: &GopTimes, shape: &GopShape, lone_picture: Option<i64>) -> i64 {
    let stored = gop.length_ms;
    if knows_its_end(gop, shape)
        || (shape.pictures == 1 && stored > 0 && stored != OLD_LONE_PICTURE_MS)
    {
        stored
    } else {
        shape.length_alone(lone_picture)
    }
}

/// Real length of each group in a sequence, using the exact same rules as [`OutputClock`]:
/// stored length when it already reaches past the last picture, otherwise the distance to the
/// following group of the same recording when they run on without a break, else
/// [`GopShape::length_alone`] with the picture length learned from neighbours.
pub fn real_lengths_ms<F>(gops: &[GopTimes], mut continues_to: F) -> Vec<u64>
where
    F: FnMut(usize, usize) -> bool,
{
    let mut out = vec![0u64; gops.len()];
    let mut lone_picture: Option<i64> = None;
    let mut prev_shape: Option<(usize, GopShape)> = None;

    for (i, gop) in gops.iter().enumerate() {
        let Some(shape) = gop.shape else {
            out[i] = gop.length_ms.max(0) as u64;
            continue;
        };
        if let Some((before, earlier)) = prev_shape {
            if continues_to(before, i) {
                if let Some(distance) = distance_to_next(&gops[before], &earlier, shape.start) {
                    lone_picture = earlier.picture_hint(distance).or(lone_picture);
                    out[before] = distance.max(1) as u64;
                }
            }
        }
        let len = length_of(gop, &shape, lone_picture);
        let fallback = if len > 0 { len } else { gop.length_ms.max(0) };
        out[i] = fallback as u64;
        lone_picture = shape.picture_hint(fallback).or(lone_picture);
        prev_shape = Some((i, shape));
    }
    out
}

/// Real length of one group seen on its own.
pub fn real_length_ms(gop: &GopTimes) -> u64 {
    match gop.shape {
        Some(shape) => {
            let len = length_of(gop, &shape, None);
            (if len > 0 { len } else { gop.length_ms.max(0) }) as u64
        }
        None => gop.length_ms.max(0) as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stitcher::sound::{Item, SoundTrack};
    use crate::video::MediaFrame;
    use std::time::Duration;

    struct Source {
        rate: (u64, u64),
        sample_rate: u64,
        group: u64,
        b_frames: bool,
    }

    const STEADY: Source = Source {
        rate: (30, 1),
        sample_rate: 48_000,
        group: 30,
        b_frames: false,
    };

    impl Source {
        fn picture(&self, n: u64) -> u64 {
            (n * 1000 * self.rate.1 + self.rate.0 / 2) / self.rate.0
        }

        /// Groups `first..=last` of one endless recording, as the RTMP server cuts them.
        fn gops(&self, first: u64, last: u64) -> Vec<Gop> {
            (first..=last)
                .map(|g| {
                    let (a, b) = (g * self.group, (g + 1) * self.group);
                    let (start, end) = (self.picture(a), self.picture(b));
                    let mut frames: Vec<MediaFrame> = (a..b)
                        .map(|n| {
                            let shown_later = if self.b_frames { 67 } else { 0 };
                            MediaFrame {
                                data: vec![
                                    if n == a { 0x17 } else { 0x27 },
                                    1,
                                    0,
                                    0,
                                    shown_later,
                                    n as u8,
                                ],
                                timestamp_ms: self.picture(n) as u32,
                                is_video: true,
                            }
                        })
                        .collect();
                    let sound = |n: u64| n * 1_024_000 / self.sample_rate;
                    frames.extend(
                        (0..)
                            .map(sound)
                            .skip_while(|ms| *ms < start)
                            .take_while(|ms| *ms < end)
                            .map(|ms| MediaFrame {
                                data: vec![0xAF, 1, 9],
                                timestamp_ms: ms as u32,
                                is_video: false,
                            }),
                    );
                    frames.sort_by_key(|f| f.timestamp_ms);
                    let mut gop = Gop::new(
                        Duration::from_millis(start),
                        Duration::from_millis(start),
                        Duration::from_millis(end - start),
                    );
                    gop.frames = frames;
                    gop
                })
                .collect()
        }
    }

    /// The same footage as an older version stored it.
    fn old(mut gops: Vec<Gop>) -> Vec<Gop> {
        for gop in &mut gops {
            gop.duration = gop.first_to_last_picture();
        }
        gops
    }

    /// 25 parts of 24 to 26 seconds with gaps between them: over 10 minutes and 24 joins.
    fn long_cut(source: &Source) -> (Vec<Gop>, Vec<usize>) {
        let (mut gops, mut parts, mut at) = (Vec::new(), Vec::new(), 3);
        for part in 0..25 {
            parts.push(gops.len());
            let length = 24 + part % 3;
            gops.extend(source.gops(at, at + length));
            at += length + 2 + part % 4;
        }
        (gops, parts)
    }

    /// Groups recorded one after the other, as one Take.
    fn one_take(gops: &[Gop]) -> OutputClock {
        OutputClock::new(gops, &origins(0, 1, 0, gops.len()))
    }

    fn origins(take: usize, source: u128, first_seq: u64, count: usize) -> Vec<GopOrigin> {
        (0..count as u64)
            .map(|n| GopOrigin {
                take,
                source: RecordedIn::Session(SourceId::from_u128(source).unwrap()),
                seq: first_seq + n,
            })
            .collect()
    }

    fn times(gops: &[Gop], video: bool) -> Vec<i64> {
        times_on(&one_take(gops), gops, video)
    }

    fn times_on(clock: &OutputClock, gops: &[Gop], video: bool) -> Vec<i64> {
        times_at(clock, gops, video, 48_000)
    }

    /// As they are in the file.
    fn times_at(clock: &OutputClock, gops: &[Gop], video: bool, sample_rate: u64) -> Vec<i64> {
        let config = if sample_rate == 48_000 {
            [0x11, 0x90]
        } else {
            [0x12, 0x10]
        };
        let mut sound = SoundTrack::new(Some(&[0xAF, 0, config[0], config[1]]));
        let mut times = Vec::new();
        for (i, gop) in gops.iter().enumerate() {
            for (at, item) in sound.group(clock, i, &gop.frames) {
                let is_video = matches!(item, Item::Frame(n) if gop.frames[n].is_video);
                if is_video == video {
                    times.push(i64::from(at));
                }
            }
        }
        times
    }

    #[test]
    fn ten_minutes_with_24_joins_keep_length_chapters_and_sound() {
        let sources = [
            STEADY,
            Source {
                group: 60,
                ..STEADY
            },
            Source {
                rate: (60, 1),
                group: 60,
                ..STEADY
            },
            Source {
                rate: (30_000, 1001),
                sample_rate: 44_100,
                ..STEADY
            },
            Source {
                b_frames: true,
                ..STEADY
            },
        ];
        for source in &sources {
            for gops_are_old in [false, true] {
                let (mut gops, parts) = long_cut(source);
                if gops_are_old {
                    gops = old(gops);
                }
                let clock = one_take(&gops);
                let video = times(&gops, true);
                let sound = times_at(&clock, &gops, false, source.sample_rate);
                let packets: usize = gops.iter().map(|g| g.frames.len()).sum();
                assert!((video.len() + sound.len()).abs_diff(packets) <= 24);

                // No hole and no overlap, at joins and between them.
                let picture = 1000 * source.rate.1 / source.rate.0;
                for pair in video.windows(2) {
                    let step = pair[1] - pair[0];
                    assert!(
                        step >= picture as i64 && step <= picture as i64 + 2,
                        "{step}"
                    );
                }
                let packet = 1_024_000 / source.sample_rate;
                for pair in sound.windows(2) {
                    let step = pair[1] - pair[0];
                    assert!(step >= packet as i64 && step <= packet as i64 + 1, "{step}");
                }

                // The file is as long as its pictures. Every length is rounded to a millisecond, and
                // the last sound can go on a little.
                let pictures = video.len() as u64 * 1000 * source.rate.1 / source.rate.0;
                let extra = clock.end_ms() as i64 - pictures as i64;
                // B-frames are shown later than they are sent, and the sound in front of them counts.
                let late = if source.b_frames { 67 } else { 0 };
                assert!((-25..=48 + late).contains(&extra), "{extra}");

                // Each part begins at its first picture.
                let late = if source.b_frames { 67 } else { 0 };
                let origin = (video[0] + late).min(sound[0]);
                assert_eq!(clock.file_ms(0, 0), 0);
                for part in parts.into_iter().skip(1) {
                    let first =
                        i64::from(clock.packet_times(part, &gops[part].frames).next().unwrap());
                    let shown = clock.file_ms(part, 0) as i64;
                    assert_eq!(shown, first - origin + late);
                }

                // Every group moves as one, so sound and picture keep their recorded offset.
                for (i, gop) in gops.iter().enumerate() {
                    let start = clock.packet_times(i, &gop.frames).next().unwrap();
                    for (ms, frame) in clock.packet_times(i, &gop.frames).zip(&gop.frames) {
                        assert_eq!(ms - start, frame.timestamp_ms - gop.frames[0].timestamp_ms);
                    }
                }
            }
        }
    }

    #[test]
    fn old_and_new_recordings_give_the_same_file() {
        let (gops, _) = long_cut(&STEADY);
        assert_eq!(times(&gops, true), times(&old(gops.clone()), true));
        assert_eq!(times(&gops, false), times(&old(gops.clone()), false));
    }

    #[test]
    fn footage_that_follows_on_keeps_its_original_spacing() {
        // Two Takes without a pause between them, and a wrap of the RTMP clock in the middle.
        let mut gops = STEADY.gops(0, 19);
        let shift = u32::MAX - 9_500;
        for gop in &mut gops {
            for frame in &mut gop.frames {
                frame.timestamp_ms = frame.timestamp_ms.wrapping_add(shift);
            }
        }
        let times = times(&gops, true);
        for (n, at) in times.iter().enumerate() {
            assert_eq!(*at, 1 + STEADY.picture(n as u64) as i64);
        }
        // The last sound packet ends up to 21 ms after the last picture.
        assert!((20_000..=20_021).contains(&one_take(&gops).end_ms()));
    }

    #[test]
    fn a_position_inside_a_group_stays_inside_it() {
        let gops = STEADY.gops(5, 6);
        let clock = one_take(&gops);
        assert_eq!(clock.file_ms(0, 400), 400);
        // The start of the last picture.
        assert_eq!(clock.file_ms(0, 5_000), 967);
        assert_eq!(clock.file_ms(1, 0), 1000);
        assert_eq!(one_take(&[]).end_ms(), 0);
    }

    /// Pictures never overlap or run backward, and neither does sound.
    fn assert_in_order(clock: &OutputClock, gops: &[Gop]) {
        for (video, shortest) in [(true, 33), (false, 20)] {
            let times = times_on(clock, gops, video);
            assert!(times.iter().all(|ms| *ms >= FIRST_PACKET_MS));
            for pair in times.windows(2) {
                assert!(pair[1] - pair[0] >= shortest, "video {video}: {pair:?}");
            }
        }
    }

    #[test]
    fn a_clock_that_happens_to_fit_is_still_another_recording() {
        // The first stream stops in its last second. Another one begins 400 ms after the start of
        // that second on its own clock.
        for are_old in [false, true] {
            for (take, source, seq) in [(1, 1, 11), (0, 2, 11), (0, 1, 12)] {
                let mut gops = STEADY.gops(0, 10);
                let mut second = STEADY.gops(10, 12);
                for gop in &mut second {
                    for frame in &mut gop.frames {
                        frame.timestamp_ms += 400;
                    }
                }
                gops.extend(second);
                if are_old {
                    gops = old(gops);
                }
                let mut from = origins(0, 1, 0, 11);
                from.extend(origins(take, source, seq, 3));
                let clock = OutputClock::new(&gops, &from);
                assert_in_order(&clock, &gops);
                assert_eq!(clock.file_ms(11, 0), 11_000);
            }
        }
    }

    #[test]
    fn takes_in_another_order_do_not_overlap() {
        for are_old in [false, true] {
            let mut gops = Vec::new();
            let mut from = Vec::new();
            // Four Takes of one stream, recorded without a pause and put in another order.
            for (take, first) in [30_u64, 10, 40, 20].into_iter().enumerate() {
                gops.extend(STEADY.gops(first, first + 9));
                from.extend(origins(take, 1, first, 10));
            }
            if are_old {
                gops = old(gops);
            }
            let clock = OutputClock::new(&gops, &from);
            assert_in_order(&clock, &gops);
            assert!(
                (40_000..=40_024).contains(&clock.end_ms()),
                "{}",
                clock.end_ms()
            );
        }
    }

    #[test]
    fn the_next_part_waits_for_the_last_shown_picture() {
        let with_b = Source {
            b_frames: true,
            ..STEADY
        };
        for are_old in [false, true] {
            let mut gops = with_b.gops(0, 4);
            gops.extend(STEADY.gops(20, 24));
            if are_old {
                gops = old(gops);
            }
            let mut from = origins(0, 1, 0, 5);
            from.extend(origins(1, 1, 5, 5));
            let clock = OutputClock::new(&gops, &from);
            assert_in_order(&clock, &gops);
            // The last picture is sent at 4,967 and shown from 5,034 to 5,067.
            let sent = i64::from(clock.packet_times(5, &gops[5].frames).next().unwrap());
            assert!(sent >= FIRST_PACKET_MS + 5_067, "{sent}");
        }
    }

    #[test]
    fn sound_before_the_first_picture_of_a_later_part_stays_in_the_file() {
        // The first part is short and silent. The sound of the second one begins 1.5 s early.
        let mut gops = STEADY.gops(0, 0);
        gops[0].frames.retain(|f| f.is_video);
        let mut second = STEADY.gops(10, 11);
        for (n, ms) in (8_500..10_000).step_by(20).enumerate() {
            second[0].frames.insert(
                n + 1,
                MediaFrame {
                    data: vec![0xAF, 1, 9],
                    timestamp_ms: ms,
                    is_video: false,
                },
            );
        }
        gops.extend(second);
        let mut from = origins(0, 1, 0, 1);
        from.extend(origins(1, 1, 1, 2));
        let clock = OutputClock::new(&gops, &from);
        assert_in_order(&clock, &gops);
        assert_eq!(clock.file_ms(1, 0), 1_500);
        assert_eq!(clock.file_ms(2, 0), 2_500);
    }

    #[test]
    fn headers_with_time_zero_stay_with_their_group() {
        // As older versions stored them.
        let mut gops = old(STEADY.gops(50, 59));
        for at in [0, 5] {
            for (data, is_video) in [(vec![0x17, 0, 0, 0, 0], true), (vec![0xAF, 0, 1], false)] {
                gops[at].frames.insert(
                    0,
                    MediaFrame {
                        data,
                        timestamp_ms: 0,
                        is_video,
                    },
                );
            }
        }
        let clock = one_take(&gops);
        assert_eq!(clock.file_ms(5, 0), 5_000);
        assert_eq!(clock.end_ms() / 100, 100);
        let first: Vec<_> = clock.packet_times(5, &gops[5].frames).take(3).collect();
        assert_eq!(first, [5_001; 3]);
    }

    #[test]
    fn a_standing_picture_is_not_counted_twice() {
        let mut gops = STEADY.gops(0, 2);
        // In the last group the pictures stop after 200 ms and the sound goes on for 3 s.
        gops[2]
            .frames
            .retain(|f| !f.is_video || f.timestamp_ms <= 2_200);
        for ms in (3_010..5_000).step_by(20) {
            gops[2].frames.push(MediaFrame {
                data: vec![0xAF, 1, 9],
                timestamp_ms: ms,
                is_video: false,
            });
        }
        for stored in [200, 3_000] {
            gops[2].duration = Duration::from_millis(stored);
            let mut all = gops.clone();
            all.extend(STEADY.gops(40, 41));
            let mut from = origins(0, 1, 0, 3);
            from.extend(origins(1, 1, 3, 2));
            let clock = OutputClock::new(&all, &from);
            assert!(
                (5_000..=5_030).contains(&clock.file_ms(3, 0)),
                "{}",
                clock.file_ms(3, 0)
            );
        }
    }

    /// The file begins with whatever comes first, a picture or a sound, and the chapters count from there.
    #[test]
    fn sound_that_begins_late_does_not_move_the_chapters() {
        for b_frames in [false, true] {
            let late = if b_frames { 67 } else { 0 };
            for begins in [0, 10, 60, 67, 90, 400, 5_000] {
                let source = Source { b_frames, ..STEADY };
                let mut gops = source.gops(3, 12);
                for gop in &mut gops {
                    gop.frames
                        .retain(|f| f.is_video || f.timestamp_ms >= 3_000 + begins);
                }
                let clock = one_take(&gops);
                let pictures = times(&gops, true);
                let sounds = times(&gops, false);
                let begin = sounds[0].min(pictures[0] + late);
                for n in 1..10 {
                    let shown = pictures[n * 30] + late - begin;
                    assert_eq!(clock.file_ms(n, 0) as i64, shown, "{b_frames} {begins}");
                }
                // The sound begins with the pictures too, less than one packet later.
                assert!(sounds[0] < pictures[0] + late + 22, "{b_frames} {begins}");
            }
        }
    }

    /// A thousand cuts of footage of every kind, and parts without sound or with sound that begins later.
    #[test]
    fn a_thousand_cuts_leave_no_hole_and_move_nothing() {
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut dice = |sides: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % sides
        };
        for rate in [(30, 1), (30_000, 1001), (60, 1), (25, 1), (60_000, 1001)] {
            for (sample_rate, b_frames) in [(48_000, false), (44_100, true), (44_100, false)] {
                let source = Source {
                    rate,
                    sample_rate,
                    group: [15, 30, 60, 250][dice(4) as usize],
                    b_frames,
                };
                let (mut gops, mut from) = (Vec::new(), Vec::new());
                for take in 0..1_001 {
                    let first = 1 + dice(60);
                    let count = 1 + dice(4);
                    let mut part = source.gops(first, first + count - 1);
                    match dice(20) {
                        0 => part
                            .iter_mut()
                            .for_each(|g| g.frames.retain(|f| f.is_video)),
                        1 => {
                            let from = part[0].frames[0].timestamp_ms + 40 + dice(700) as u32;
                            let late = |f: &MediaFrame| f.is_video || f.timestamp_ms > from;
                            part[0].frames.retain(late);
                        }
                        _ => {}
                    }
                    from.extend(origins(take, 1, first, part.len()));
                    gops.extend(part);
                }
                let clock = OutputClock::new(&gops, &from);
                let what = format!("{rate:?} {sample_rate} {b_frames} {}", source.group);

                let pictures = times_at(&clock, &gops, true, sample_rate);
                let length = 1000 * source.rate.1 as i64 / source.rate.0 as i64;
                for pair in pictures.windows(2) {
                    assert!(
                        (length..=length + 1).contains(&(pair[1] - pair[0])),
                        "{what}"
                    );
                }
                let shown: i64 = gops.iter().map(|g| g.duration.as_millis() as i64).sum();
                let off = clock.end_ms() as i64 - shown;
                let late = if b_frames { 67 } else { 0 };
                assert!((-40..=40 + late).contains(&off), "{what}: {off}");

                let sounds = times_at(&clock, &gops, false, sample_rate);
                let packet = 1_024_000.0 / sample_rate as f64;
                for (n, at) in sounds.iter().enumerate() {
                    let exact = sounds[0] as f64 + n as f64 * packet;
                    assert!((*at as f64 - exact).abs() <= 1.0, "{what}: {n}");
                }

                let config = if sample_rate == 48_000 {
                    0x1190_u16
                } else {
                    0x1210
                };
                let [a, b] = config.to_be_bytes();
                let mut sound = SoundTrack::new(Some(&[0xAF, 0, a, b]));
                for (i, gop) in gops.iter().enumerate() {
                    let own: Vec<u32> = clock.packet_times(i, &gop.frames).collect();
                    let mut last = None;
                    for (at, item) in sound.group(&clock, i, &gop.frames) {
                        let Item::Frame(n) = item else { continue };
                        assert!(last < Some(n), "{what}: packet {n} twice");
                        last = Some(n);
                        let off = f64::from(at) - f64::from(own[n]);
                        let most = if gop.frames[n].is_video {
                            0.0
                        } else {
                            packet / 2.0 + 1.5
                        };
                        assert!(off.abs() <= most, "{what}: group {i} is off by {off} ms");
                    }
                }
                assert!(sound.left_out <= 1_000, "{what}: {}", sound.left_out);
            }
        }
    }
}
