//! The time axis of an exported file. Packets and chapters both take their times from here, so a
//! chapter cannot disagree with the picture it names.

use crate::video::{ms_since, Gop, GopShape};

/// The first packet of the FLV. The sequence headers sit at 0.
const FIRST_PACKET_MS: i64 = 1;
/// What older recordings stored as the length of a group with one picture.
const OLD_LONE_PICTURE_MS: i64 = 2000;

struct Placed {
    /// Time of the first picture's packet in the FLV.
    start: i64,
    /// Same moment as seen in the finished file.
    shown: i64,
    length: i64,
    stamp: u32,
}

/// Places every group of an export.
///
/// Groups that follow on keep the distance they were recorded with. At a join the next group
/// starts where the last picture ends, or up to one sound packet later if the sound before the
/// join would otherwise overlap the sound after it. Picture and sound of a group always move by
/// the same amount, so their offset cannot change over a long file.
pub struct OutputClock {
    gops: Vec<Placed>,
    end: i64,
}

impl OutputClock {
    pub fn of(gops: &[Gop]) -> Self {
        let mut placed: Vec<Placed> = Vec::with_capacity(gops.len());
        let mut previous: Option<(&Gop, GopShape)> = None;
        let mut sound_end = i64::MIN;
        let mut lone_picture = None;
        let mut origin = i64::MAX;
        let mut end = 0;
        for gop in gops {
            let Some(shape) = GopShape::of(&gop.frames) else {
                let at = placed
                    .last()
                    .map_or(FIRST_PACKET_MS, |p| p.start + p.length);
                placed.push(Placed {
                    start: at,
                    shown: at,
                    length: 0,
                    stamp: 0,
                });
                previous = None;
                continue;
            };
            let start = match (placed.last_mut(), &previous) {
                (Some(before), Some((gop, earlier))) => {
                    match distance_to_next(gop, earlier, shape.start) {
                        Some(distance) => {
                            // A group that follows on lasts until the next one begins.
                            before.length = distance;
                            lone_picture = Some(distance - earlier.last_picture);
                            before.start + distance
                        }
                        None => {
                            let sound = shape
                                .audio
                                .map_or(i64::MIN, |(first, ..)| sound_end.saturating_sub(first));
                            sound.max(before.start + before.length)
                        }
                    }
                }
                (Some(before), None) => before.start + before.length,
                (None, _) => FIRST_PACKET_MS - shape.first_packet,
            };
            if let Some((_, last, length)) = shape.audio {
                sound_end = sound_end.max(start + last + length);
            }
            origin = origin.min(start + shape.first_presented);
            let length = length_of(gop, &shape, lone_picture);
            let shown = start + shape.first_shown;
            end = shown + length;
            placed.push(Placed {
                start,
                shown,
                length,
                stamp: shape.start,
            });
            previous = Some((gop, shape));
        }
        // FFmpeg and both built-in exporters move the earliest packet of the file to 0.
        let origin = if origin == i64::MAX { 0 } else { origin };
        for gop in &mut placed {
            gop.shown -= origin;
        }
        Self {
            gops: placed,
            end: end - origin,
        }
    }

    /// Time of one packet in the FLV handed to the exporter.
    pub fn packet_ms(&self, gop: usize, timestamp_ms: u32) -> u32 {
        let placed = &self.gops[gop];
        (placed.start + ms_since(placed.stamp, timestamp_ms)).max(0) as u32
    }

    /// Time in the finished file, `offset_ms` after the first picture of a group. The very first
    /// one is 0 even if sound begins a moment before the picture, because the first chapter has
    /// to start with the file.
    pub fn file_ms(&self, gop: usize, offset_ms: u64) -> u64 {
        let placed = &self.gops[gop];
        let offset = (offset_ms as i64).min((placed.length - 1).max(0));
        if gop == 0 && offset == 0 {
            return 0;
        }
        (placed.shown + offset).max(0) as u64
    }

    /// Where the last picture ends.
    pub fn end_ms(&self) -> u64 {
        self.end.max(0) as u64
    }
}

/// A length measured up to the next keyframe is longer than the distance between the first and
/// the last picture. Older recordings stored exactly that distance.
fn knows_its_end(gop: &Gop, shape: &GopShape) -> bool {
    shape.pictures > 1 && gop.duration.as_millis() as i64 > shape.last_picture
}

fn distance_to_next(gop: &Gop, shape: &GopShape, next_start: u32) -> Option<i64> {
    let distance = ms_since(shape.start, next_start);
    if distance > 0 && gop.duration.as_millis() as i64 == distance {
        return Some(distance);
    }
    if knows_its_end(gop, shape) {
        return None; // Paused, cut or interrupted here.
    }
    shape.follows_on(next_start)
}

fn length_of(gop: &Gop, shape: &GopShape, lone_picture: Option<i64>) -> i64 {
    let stored = gop.duration.as_millis() as i64;
    if knows_its_end(gop, shape)
        || (shape.pictures == 1 && stored > 0 && stored != OLD_LONE_PICTURE_MS)
    {
        stored
    } else {
        shape.length_alone(lone_picture)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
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

    fn times(gops: &[Gop], video: bool) -> Vec<i64> {
        let clock = OutputClock::of(gops);
        gops.iter()
            .enumerate()
            .flat_map(|(i, g)| {
                g.frames
                    .iter()
                    .filter(move |f| f.is_video == video)
                    .map(|f| (i, f.timestamp_ms))
                    .collect::<Vec<_>>()
            })
            .map(|(i, ms)| i64::from(clock.packet_ms(i, ms)))
            .collect()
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
                let clock = OutputClock::of(&gops);
                let video = times(&gops, true);
                let sound = times(&gops, false);
                let packets: usize = gops.iter().map(|g| g.frames.len()).sum();
                assert_eq!(video.len() + sound.len(), packets);

                // Nothing overlaps or runs backward, at joins and between them.
                let picture = 1000 * source.rate.1 / source.rate.0;
                for pair in video.windows(2) {
                    let step = pair[1] - pair[0];
                    assert!(
                        step >= picture as i64 && step <= picture as i64 + 26,
                        "{step}"
                    );
                }
                let packet = 1_024_000 / source.sample_rate;
                for pair in sound.windows(2) {
                    let step = pair[1] - pair[0];
                    assert!(
                        step >= packet as i64 - 1 && step <= 2 * packet as i64 + 4,
                        "{step}"
                    );
                }

                // The file is as long as its pictures, plus less than one sound packet per join.
                let pictures = video.len() as u64 * 1000 * source.rate.1 / source.rate.0;
                let extra = clock.end_ms() as i64 - pictures as i64;
                assert!((-25..=25 * 24).contains(&extra), "{extra}");

                // Each part begins at its first picture.
                let late = if source.b_frames { 67 } else { 0 };
                let origin = (video[0] + late).min(sound[0]);
                assert_eq!(clock.file_ms(0, 0), 0);
                for part in parts.into_iter().skip(1) {
                    let first = i64::from(clock.packet_ms(part, gops[part].pts.as_millis() as u32));
                    let shown = clock.file_ms(part, 0) as i64;
                    assert_eq!(shown, first - origin + late);
                }

                // Every group moves as one, so sound and picture keep their recorded offset.
                for (i, gop) in gops.iter().enumerate() {
                    let start = gop.pts.as_millis() as u32;
                    for frame in &gop.frames {
                        assert_eq!(
                            clock.packet_ms(i, frame.timestamp_ms) - clock.packet_ms(i, start),
                            frame.timestamp_ms - start
                        );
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
        assert_eq!(OutputClock::of(&gops).end_ms(), 20_000);
    }

    #[test]
    fn a_position_inside_a_group_stays_inside_it() {
        let gops = STEADY.gops(5, 6);
        let clock = OutputClock::of(&gops);
        assert_eq!(clock.file_ms(0, 400), 400);
        assert_eq!(clock.file_ms(0, 5_000), 999);
        assert_eq!(clock.file_ms(1, 0), 1000);
        assert_eq!(OutputClock::of(&[]).end_ms(), 0);
    }
}
