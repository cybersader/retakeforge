//! Where the sound packets of an export go.
//!
//! The cut lies between two pictures, and a sound packet lies across it: it has 21 or 23 ms, and its
//! borders do not know the pictures. If every part kept its own times, the sound would have a small hole
//! or an overlap at each join. Many programs put sound packets one behind the other and do not look at
//! their times, so after 100 cuts the sound would be up to some hundred milliseconds beside the picture.
//!
//! So all packets of the file stand on one grid, one right behind the other. At a join, the packet of the
//! next part that fits best goes on, which is never more than half a packet beside its picture. For that a
//! packet is left out, or a silent one of the same length stands between the parts. Every join looks at
//! the pictures again, so nothing adds up. No sound is encoded again.

use super::clock::OutputClock;
use crate::video::MediaFrame;

/// Every AAC packet of the kinds that OBS sends holds this many samples.
const SAMPLES: i64 = 1024;
/// The length of a packet in microseconds if the header does not tell it.
const USUAL_PACKET_US: i64 = 21_333;

struct Format {
    rate: i64,
    silence: Vec<u8>,
}

struct Bits<'a>(&'a [u8], usize);

impl Bits<'_> {
    fn take(&mut self, count: usize) -> Option<u32> {
        let mut value = 0;
        for _ in 0..count {
            let byte = self.0.get(self.1 / 8)?;
            value = value << 1 | u32::from(byte >> (7 - self.1 % 8) & 1);
            self.1 += 1;
        }
        Some(value)
    }
}

impl Format {
    /// From the AAC header as RTMP sends it. `None` for a kind whose packets are not known here.
    fn of(header: &[u8]) -> Option<Self> {
        const RATES: [i64; 13] = [
            96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025,
            8_000, 7_350,
        ];
        let mut bits = Bits(header.get(2..)?, 0);
        if header[0] >> 4 != 10 || header[1] != 0 || bits.take(5)? != 2 {
            return None;
        }
        let rate = match bits.take(4)? as usize {
            15 => i64::from(bits.take(24)?),
            index => *RATES.get(index)?,
        };
        let channels = bits.take(4)?;
        let long_packets = bits.take(1)? == 0;
        let silence = silent_packet(channels)?;
        (long_packets && rate >= 7_350).then_some(Self { rate, silence })
    }
}

/// An AAC packet without any sound in it. ISO 14496-3 describes the elements of each channel layout.
/// Nothing is said about any frequency band, so a decoder has only zeros.
fn silent_packet(channels: u32) -> Option<Vec<u8>> {
    const SINGLE: u32 = 0;
    const PAIR: u32 = 1;
    const LOW: u32 = 3;
    let elements: &[u32] = match channels {
        1 => &[SINGLE],
        2 => &[PAIR],
        3 => &[SINGLE, PAIR],
        4 => &[SINGLE, PAIR, SINGLE],
        5 => &[SINGLE, PAIR, PAIR],
        6 => &[SINGLE, PAIR, PAIR, LOW],
        7 => &[SINGLE, PAIR, PAIR, PAIR, LOW],
        _ => return None,
    };
    let mut bits = String::new();
    let mut seen = [0u32; 4];
    for kind in elements {
        let number = seen[*kind as usize];
        seen[*kind as usize] += 1;
        bits += &format!("{kind:03b}{number:04b}");
        // One long window, no bands, no prediction.
        const WINDOW: &str = "00000000000";
        // A gain, and neither pulses nor noise shaping nor gain control.
        const NOTHING: &str = "000";
        const GAIN: &str = "00000000";
        if *kind == PAIR {
            // Both channels share the window, and neither is the difference of the two.
            bits += &format!("1{WINDOW}00{GAIN}{NOTHING}{GAIN}{NOTHING}");
        } else {
            bits += &format!("{GAIN}{WINDOW}{NOTHING}");
        }
    }
    bits += "111";
    let mut packet = vec![0xAF, 1];
    packet.extend(bits.as_bytes().chunks(8).map(|byte| {
        let ones = |value: u8, bit: &u8| value << 1 | (bit - b'0');
        byte.iter().fold(0, ones) << (8 - byte.len())
    }));
    Some(packet)
}

/// What comes at a time of the FLV that is handed to the exporter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// A packet of the group, by its place in it.
    Frame(usize),
    Silence,
}

/// Puts the sound of an export in its place, one group after the other.
pub struct SoundTrack {
    format: Option<Format>,
    /// The time of the first packet in microseconds, once there is one.
    base_us: Option<i64>,
    placed: i64,
    last_ms: i64,
    /// No packet of this part has been placed yet.
    part_begins: bool,
    pub left_out: usize,
    pub silent: usize,
}

impl SoundTrack {
    pub fn new(header: Option<&[u8]>) -> Self {
        Self {
            format: header.and_then(Format::of),
            base_us: None,
            placed: 0,
            last_ms: i64::MIN,
            part_begins: true,
            left_out: 0,
            silent: 0,
        }
    }

    /// What a silent packet looks like in the FLV.
    pub fn silence(&self) -> &[u8] {
        self.format.as_ref().map_or(&[], |format| &format.silence)
    }

    fn after(&self, packets: i64) -> i64 {
        let format = self.format.as_ref();
        format.map_or(packets * USUAL_PACKET_US, |format| {
            packets * SAMPLES * 1_000_000 / format.rate
        })
    }

    /// No packet is placed earlier than this before its own time.
    pub fn margin_ms(&self) -> u32 {
        (self.after(2) / 1000 + 1) as u32
    }

    /// Where the next packet goes.
    fn next_us(&self) -> i64 {
        self.base_us.unwrap_or(0) + self.after(self.placed)
    }

    fn place(&mut self) -> u32 {
        // Rounded, so that every exporter finds the exact grid again.
        self.last_ms = (self.next_us() + 500).div_euclid(1000);
        self.placed += 1;
        self.last_ms.max(0) as u32
    }

    /// How far a packet may be from its own time. Inside a part the packets follow each other already.
    /// Only a clear gap counts there, not the unsteady clock of a sender.
    fn tolerance(&self, part_begins: bool) -> i64 {
        self.after(1) / if part_begins { 2 } else { 1 }
    }

    /// Fill what is missing before a packet that belongs at `at_ms`.
    fn fill(&mut self, at_ms: i64, part_begins: bool, out: &mut Vec<(u32, Item)>) {
        if self.format.is_none() {
            return;
        }
        if at_ms * 1000 - self.next_us() <= self.tolerance(part_begins) {
            return;
        }
        while at_ms * 1000 - self.next_us() > self.tolerance(true) {
            let at = self.place();
            self.silent += 1;
            out.push((at, Item::Silence));
        }
    }

    /// Does a packet that belongs at `at_ms` fit in? Its part ends at `until_ms`.
    fn takes(&self, at_ms: i64, until_ms: i64) -> bool {
        if self.format.is_none() {
            return self.last_ms == i64::MIN || (at_ms - self.last_ms) * 2_000 >= USUAL_PACKET_US;
        }
        let next = self.next_us();
        next - at_ms * 1000 <= self.tolerance(self.part_begins)
            && next
                < until_ms
                    .saturating_mul(1000)
                    .saturating_add(self.after(1) / 2)
    }

    /// The packets of one group with their times. Pictures keep the times of the clock.
    pub fn group(
        &mut self,
        clock: &OutputClock,
        group: usize,
        frames: &[MediaFrame],
    ) -> Vec<(u32, Item)> {
        let mut out = Vec::with_capacity(frames.len() + 1);
        self.part_begins |= clock.begins_part(group);
        if self.base_us.is_none() {
            if let Some((at, begin)) = clock.first_sound() {
                // Sound that begins later than the pictures begins with silence.
                let missing = ((at - begin) * 1000 / self.after(1)).max(0);
                let missing = if self.format.is_some() { missing } else { 0 };
                self.base_us = Some(at * 1000 - self.after(missing));
                self.fill(at, true, &mut out);
            }
        }
        let until = clock.part_end(group);
        for (n, (at, frame)) in clock.packet_times(group, frames).zip(frames).enumerate() {
            if frame.is_video || !frame.is_media() {
                out.push((at, Item::Frame(n)));
                continue;
            }
            let own_ms = i64::from(at);
            self.fill(own_ms, self.part_begins, &mut out);
            if !self.takes(own_ms, until) {
                self.left_out += 1;
                // The next one has to fit as well as at a join.
                self.part_begins = true;
                continue;
            }
            let at = if self.format.is_some() {
                self.place()
            } else {
                self.last_ms = own_ms;
                at
            };
            self.part_begins = false;
            out.push((at, Item::Frame(n)));
        }
        // Now, because the exporter wants the packets in order, and the next sound can be hours away.
        if let Some((at, begins_part)) = clock.next_sound(group) {
            self.fill(at, begins_part || self.part_begins, &mut out);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Object type 2, the index of 48 kHz, and the channels.
    fn header(channels: u8) -> [u8; 4] {
        [0xAF, 0, 2 << 3 | 3 >> 1, (3 & 1) << 7 | channels << 3]
    }

    #[test]
    fn the_header_tells_the_length_of_a_packet() {
        let packet = |header: &[u8]| Format::of(header).map(|format| format.rate);
        assert_eq!(packet(&header(2)), Some(48_000));
        assert_eq!(packet(&[0xAF, 0, 0x12, 0x10, 0x56, 0xE5, 0]), Some(44_100));
        // Main profile, packets of 960 samples, two channels of another layout, and half a header.
        assert_eq!(packet(&[0xAF, 0, 0x09, 0x90]), None);
        assert_eq!(packet(&[0xAF, 0, 0x11, 0x94]), None);
        assert_eq!(packet(&[0xAF, 0, 0x11, 0x80]), None);
        assert_eq!(packet(&[0xAF, 0, 0x11]), None);
    }

    /// FFmpeg reads the silent packet of every layout without a complaint, and hears nothing.
    #[test]
    fn a_silent_packet_is_silent() {
        let dir = tempfile::tempdir().unwrap();
        for channels in 1..=7u8 {
            let track = SoundTrack::new(Some(&header(channels)));
            let packet = &track.silence()[2..];
            let size = packet.len() + 7;
            let mut adts = Vec::new();
            for _ in 0..10 {
                adts.extend([
                    0xFF,
                    0xF1,
                    1 << 6 | 3 << 2 | channels >> 2,
                    (channels & 3) << 6 | (size >> 11) as u8,
                    (size >> 3) as u8,
                    ((size & 7) << 5) as u8 | 0x1F,
                    0xFC,
                ]);
                adts.extend(packet);
            }
            let path = dir.path().join("silence.aac");
            std::fs::write(&path, adts).unwrap();
            let Ok(output) = std::process::Command::new("ffmpeg")
                .args(["-v", "warning", "-xerror", "-f", "aac", "-i"])
                .arg(&path)
                .args(["-f", "s16le", "-"])
                .output()
            else {
                return;
            };
            let said = String::from_utf8_lossy(&output.stderr);
            let complaint = said
                .lines()
                .find(|line| !line.contains("duration from bitrate"));
            assert!(output.status.success(), "{channels}: {said}");
            assert_eq!(complaint, None, "{channels}");
            let heard = if channels == 7 {
                8
            } else {
                usize::from(channels)
            };
            assert!(output.stdout.len() >= 9 * 1024 * 2 * heard, "{channels}");
            assert!(output.stdout.iter().all(|byte| *byte == 0), "{channels}");
        }
    }
}
