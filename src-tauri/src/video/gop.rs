//! GOP (Group of Pictures) Data Structure

use bytes::Bytes;
use serde::{Deserialize, Serialize};
use std::time::Duration;

/// A single video or audio frame with timestamp
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaFrame {
    /// Frame data (RTMP packet payload)
    pub data: Vec<u8>,
    /// Timestamp in milliseconds
    pub timestamp_ms: u32,
    /// Is this a video frame (true) or audio frame (false)
    pub is_video: bool,
}

/// A video packet that is not a picture: the H.264 sequence header (type 0) or the end-of-sequence
/// mark (type 2) that some senders write.
fn avc_packet_type(data: &[u8]) -> Option<u8> {
    (data.len() >= 2 && data[0] == 0x17).then(|| data[1])
}

/// Does this packet hold a picture or sound? Two bytes of the payload tell. Codec headers and the
/// end-of-sequence mark hold neither.
pub fn is_media_packet(is_video: bool, payload: &[u8]) -> bool {
    if is_video {
        !matches!(avc_packet_type(payload), Some(0 | 2))
    } else {
        !(payload.len() >= 2 && payload[0] >> 4 == 10 && payload[1] == 0)
    }
}

impl MediaFrame {
    pub fn is_picture(&self) -> bool {
        self.is_video && is_media_packet(true, &self.data)
    }

    /// Codec headers and the end-of-sequence mark carry no media. Their timestamps mean nothing:
    /// some relays send every header with 0.
    pub fn is_media(&self) -> bool {
        is_media_packet(self.is_video, &self.data)
    }

    /// Milliseconds between the packet's own time and the moment its picture is shown (B-frames).
    fn composition_ms(&self) -> i64 {
        match self.data.get(..5) {
            Some(&[kind, 1, a, b, c]) if self.is_video && kind & 0x0F == 7 => {
                i64::from(i32::from_be_bytes([a, b, c, 0]) >> 8)
            }
            _ => 0,
        }
    }
}

/// Distance between two RTMP timestamps. They are 32-bit milliseconds and wrap after 49.7 days.
pub fn ms_since(start: u32, at: u32) -> i64 {
    i64::from(at.wrapping_sub(start) as i32)
}

/// If nothing arrived for longer than this before the next picture, the footage has a break.
const BREAK_MS: i64 = 250;
/// A group with one picture and no sound shows no rhythm, so only a clear stop counts as a break.
/// This is the shortest gap at which a recording is split into a new Take.
const LONE_PICTURE_BREAK_MS: i64 = 4000;
/// A longer step between two pictures is a stall. It says nothing about the next picture.
const STALL_MS: i64 = 1000;
/// Sound may be this much ahead of the pictures around it. More means that the clock stepped back.
const SOUND_AHEAD_MS: i64 = 50;
/// The length of a picture when nothing in the footage tells it.
const UNKNOWN_PICTURE_MS: i64 = 33;

/// The times inside one group, measured from its pictures and sound. All values are milliseconds
/// from the first picture (from the first sound if the group has no picture).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GopShape {
    pub start: u32,
    pub first_packet: i64,
    pub last_packet: i64,
    pub pictures: i64,
    pub last_picture: i64,
    /// First and last sound packet, and the length of one.
    pub audio: Option<(i64, i64, i64)>,
    /// When the first picture is shown, and the one that is shown last.
    pub first_shown: i64,
    pub last_shown: i64,
    /// The earliest moment at which this group shows or plays anything.
    pub first_presented: i64,
    usual_step: i64,
    last_step: i64,
}

impl GopShape {
    pub fn of(frames: &[MediaFrame]) -> Option<Self> {
        let first = frames
            .iter()
            .find(|f| f.is_picture())
            .or_else(|| frames.iter().find(|f| f.is_media()))?;
        let mut shape = Self {
            start: first.timestamp_ms,
            first_packet: 0,
            last_packet: 0,
            pictures: 0,
            last_picture: 0,
            audio: None,
            first_shown: first.composition_ms(),
            last_shown: first.composition_ms(),
            first_presented: i64::MAX,
            usual_step: 0,
            last_step: 0,
        };
        let mut sounds = 0;
        let mut steps = Vec::new();
        for frame in frames.iter().filter(|f| f.is_media()) {
            let at = ms_since(shape.start, frame.timestamp_ms);
            shape.first_packet = shape.first_packet.min(at);
            shape.last_packet = shape.last_packet.max(at);
            if frame.is_picture() {
                if shape.pictures > 0 {
                    shape.last_step = (at - shape.last_picture).max(0);
                    steps.push(shape.last_step);
                }
                let shown = at + frame.composition_ms();
                shape.pictures += 1;
                shape.last_picture = shape.last_picture.max(at);
                shape.last_shown = shape.last_shown.max(shown);
                shape.first_presented = shape.first_presented.min(shown);
            } else {
                sounds += 1;
                let first = shape.audio.map_or(at, |(first, ..)| first);
                shape.audio = Some((first, at, 0));
                shape.first_presented = shape.first_presented.min(at);
            }
        }
        steps.sort_unstable();
        shape.usual_step = steps.get(steps.len() / 2).copied().unwrap_or(0);
        if let Some((first, last, length)) = shape.audio.as_mut() {
            // 1024 samples are 21.3 ms at 48 kHz and 23.2 ms at 44.1 kHz. Timestamps are whole
            // milliseconds, so the mean over the group is closer than any single step.
            *length = if sounds > 1 {
                (*last - *first + (sounds - 1) / 2) / (sounds - 1)
            } else {
                21
            };
        }
        Some(shape)
    }

    /// Length of the last picture, from the pictures before it. A stall is not a frame rate.
    pub fn last_picture_ms(&self) -> Option<i64> {
        let steps = self.pictures - 1;
        if steps < 1 {
            return None;
        }
        let steady = (self.last_step * steps - self.last_picture).abs() <= steps;
        let ms = if steady {
            // 30 fps alternates between 33 and 34 ms. The mean keeps the group at 1000 ms.
            (self.last_picture * self.pictures + steps / 2) / steps - self.last_picture
        } else {
            self.last_step.min(self.usual_step)
        };
        (1..=STALL_MS).contains(&ms).then_some(ms)
    }

    /// Length of the group when nothing follows it. `lone_picture_ms` is used if the group does
    /// not tell the length of a picture. A picture that stands while the sound goes on lasts as
    /// long as the sound.
    pub fn length_alone(&self, lone_picture_ms: Option<i64>) -> i64 {
        let pictures = if self.pictures == 0 {
            0
        } else {
            self.last_picture
                + self
                    .last_picture_ms()
                    .or(lone_picture_ms)
                    .unwrap_or(UNKNOWN_PICTURE_MS)
        };
        match self.audio {
            Some((_, last, length)) if self.pictures > 0 && last - pictures > BREAK_MS => {
                last + length
            }
            _ => pictures,
        }
    }

    /// The length of a single picture that a group of this length suggests for its neighbours.
    pub fn picture_hint(&self, length: i64) -> Option<i64> {
        let ms = length - self.last_picture;
        (1..=STALL_MS).contains(&ms).then_some(ms)
    }

    /// Distance to the next group's first picture if the footage runs on without a break. Sound
    /// that continues while pictures are missing (frames dropped by the sender) is no break. Only
    /// meaningful for two groups that were recorded one after the other.
    pub fn follows_on(&self, next_start: u32) -> Option<i64> {
        let distance = ms_since(self.start, next_start);
        let limit = if self.pictures == 1 && self.audio.is_none() {
            LONE_PICTURE_BREAK_MS
        } else {
            BREAK_MS.max(3 * self.usual_step.min(STALL_MS))
        };
        let gap = distance - self.last_packet;
        (distance > self.last_picture && (-SOUND_AHEAD_MS..=limit).contains(&gap))
            .then_some(distance)
    }
}

/// Video codec carried by a GOP. The pipeline is H.264 today, but the codec is
/// tracked per-GOP (not hardcoded) so the buffer/spool/export do not bake in the
/// assumption. The numeric value is the RTMP codec id. Extend this enum to add codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[repr(u8)]
pub enum VideoCodec {
    #[default]
    H264 = 7,
}

impl VideoCodec {
    /// Map an RTMP video codec id (low nibble of the packet header byte) to a codec.
    /// Unknown ids fall back to H.264 (the only codec we ingest today).
    pub fn from_rtmp_codec_id(id: u8) -> Self {
        match id {
            7 => Self::H264,
            _ => Self::H264,
        }
    }
}

/// Audio codec carried by a GOP. AAC today; tracked per-GOP, not hardcoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[repr(u8)]
pub enum AudioCodec {
    #[default]
    Aac = 10,
}

impl AudioCodec {
    /// Map an RTMP audio sound-format id (high nibble of the packet header byte) to a codec.
    pub fn from_rtmp_codec_id(id: u8) -> Self {
        match id {
            10 => Self::Aac,
            _ => Self::Aac,
        }
    }
}

/// A Group of Pictures - the unit of storage in our ring buffer
#[derive(Debug, Clone)]
pub struct Gop {
    /// Individual frames with timestamps (video and audio interleaved)
    pub frames: Vec<MediaFrame>,

    /// Presentation timestamp (when to display first frame)
    pub pts: Duration,

    /// Decode timestamp (when to decode first frame)
    pub dts: Duration,

    /// How long this GOP lasts: up to the first picture of the next GOP if the footage follows on,
    /// otherwise up to the end of its last picture. Older recordings stored the
    /// distance from the first to the last picture, which leaves out the last one.
    pub duration: Duration,

    /// Video codec of this GOP (H.264 today; tracked, not hardcoded)
    pub video_codec: VideoCodec,

    /// Audio codec of this GOP (AAC today; tracked, not hardcoded)
    pub audio_codec: AudioCodec,

    /// Host wall-clock time (microseconds since the UNIX epoch) when this GOP was
    /// assembled. A per-GOP arrival stamp for multi-input sync and diagnostics.
    /// 0 means unknown (e.g. restored from a spool written before this field existed).
    pub arrival_time_us: u64,
}

impl Gop {
    /// Create a new empty GOP
    pub fn new(pts: Duration, dts: Duration, duration: Duration) -> Self {
        Self {
            frames: Vec::new(),
            pts,
            dts,
            duration,
            video_codec: VideoCodec::default(),
            audio_codec: AudioCodec::default(),
            arrival_time_us: 0,
        }
    }

    /// Get the size of this GOP in bytes (video only)
    pub fn size(&self) -> usize {
        self.frames
            .iter()
            .filter(|f| f.is_video)
            .map(|f| f.data.len())
            .sum()
    }

    /// Get the total size including audio
    pub fn total_size(&self) -> usize {
        self.frames.iter().map(|f| f.data.len()).sum()
    }

    /// Get video data concatenated (for backwards compatibility)
    pub fn data(&self) -> Vec<u8> {
        self.frames
            .iter()
            .filter(|f| f.is_video)
            .flat_map(|f| f.data.clone())
            .collect()
    }

    /// Get audio data concatenated (for backwards compatibility)
    pub fn audio_data(&self) -> Vec<u8> {
        self.frames
            .iter()
            .filter(|f| !f.is_video)
            .flat_map(|f| f.data.clone())
            .collect()
    }

    /// Get the end timestamp (pts + duration)
    pub fn end_pts(&self) -> Duration {
        self.pts + self.duration
    }

    /// The keyframe this GOP begins with. A codec header may stand in front of it.
    pub fn keyframe(&self) -> Option<&MediaFrame> {
        self.frames.iter().find(|f| f.is_picture())
    }

    /// Distance from the first to the last picture, without the length of the last one. This is
    /// what `duration` held before. The Delay Loop counts back with it and must not change.
    pub fn first_to_last_picture(&self) -> Duration {
        match GopShape::of(&self.frames) {
            Some(shape) if shape.last_picture > 0 => {
                Duration::from_millis(shape.last_picture as u64)
            }
            Some(_) => Duration::from_millis(2000),
            None => self.duration,
        }
    }

    /// Check if a timestamp falls within this GOP
    pub fn contains_timestamp(&self, timestamp: Duration) -> bool {
        timestamp >= self.pts && timestamp < self.end_pts()
    }
}

/// Builder for constructing GOPs from incoming RTMP video/audio data
#[derive(Debug)]
pub struct GopBuilder {
    frames: Vec<MediaFrame>,
    start_pts: Option<Duration>,
    start_dts: Option<Duration>,
    /// Length of the last picture before this group, for a group that has only one picture.
    picture_ms: Option<i64>,
    /// The latest sequence header. It belongs to the next keyframe.
    header: Option<Vec<u8>>,
    /// When true, skip all inter frames until a keyframe arrives.
    /// Set after reset (e.g., pause/resume) to ensure GOPs start cleanly.
    waiting_for_keyframe: bool,
    /// Codec of the frames being accumulated, read from the RTMP packet headers.
    video_codec: VideoCodec,
    audio_codec: AudioCodec,
}

impl Default for GopBuilder {
    fn default() -> Self {
        Self {
            frames: Vec::new(),
            start_pts: None,
            start_dts: None,
            picture_ms: None,
            header: None,
            waiting_for_keyframe: true, // Always start by waiting for a keyframe
            video_codec: VideoCodec::default(),
            audio_codec: AudioCodec::default(),
        }
    }
}

impl GopBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add NAL unit data to the current GOP (legacy method)
    pub fn push_nal(&mut self, nal_data: &[u8], pts: Duration, dts: Duration) {
        if self.start_pts.is_none() {
            self.start_pts = Some(pts);
            self.start_dts = Some(dts);
        }
        self.frames.push(MediaFrame {
            data: nal_data.to_vec(),
            timestamp_ms: pts.as_millis() as u32,
            is_video: true,
        });
    }

    /// Push video data from RTMP stream
    /// Returns Some(Gop) if a keyframe was detected and previous GOP is complete
    pub fn push_video_data(&mut self, data: &Bytes, timestamp: Duration) -> Option<Gop> {
        if data.len() < 2 {
            return None;
        }

        // RTMP video packet format:
        // Byte 0: Frame type (4 bits) + Codec ID (4 bits)
        // Frame type 1 = keyframe, 2 = inter frame
        let frame_type = (data[0] >> 4) & 0x0F;
        match avc_packet_type(data) {
            // A header neither opens, closes nor measures a GOP. It waits for its keyframe.
            Some(0) => {
                self.header = Some(data.to_vec());
                return None;
            }
            // The end-of-sequence mark belongs to the footage before it.
            Some(2) => {
                self.push_unmeasured(data, true);
                return None;
            }
            _ => {}
        }
        let is_keyframe = frame_type == 1;

        // After reset, skip inter frames until we see a keyframe.
        // Inter frames (P-frames) reference previous frames that don't exist
        // after a reset, so including them creates undecodable GOPs.
        if self.waiting_for_keyframe && !is_keyframe {
            tracing::debug!(
                "Skipping inter frame at {}ms (waiting for keyframe after reset)",
                timestamp.as_millis()
            );
            return None;
        }

        if is_keyframe {
            if self.waiting_for_keyframe {
                tracing::info!(
                    "Got keyframe at {}ms after reset — starting clean GOP",
                    timestamp.as_millis()
                );
            }
            self.waiting_for_keyframe = false;
        }

        // If this is a keyframe and we have pictures, complete the current GOP
        let completed_gop = if is_keyframe && self.start_pts.is_some() {
            let gop = self.build_internal(Some(timestamp.as_millis() as u32));
            self.reset_internal(); // Use internal reset that doesn't set waiting_for_keyframe
            gop
        } else {
            None
        };

        // The GOP starts with its keyframe, and the header in front of it takes the same time
        if self.start_pts.is_none() {
            self.start_pts = Some(timestamp);
            self.start_dts = Some(timestamp);
            if let Some(data) = self.header.take() {
                self.frames.push(MediaFrame {
                    data,
                    timestamp_ms: timestamp.as_millis() as u32,
                    is_video: true,
                });
            }
        }

        // Track the codec from the RTMP packet header (low nibble of byte 0).
        self.video_codec = VideoCodec::from_rtmp_codec_id(data[0] & 0x0F);

        // Store the video frame with its timestamp
        self.frames.push(MediaFrame {
            data: data.to_vec(),
            timestamp_ms: timestamp.as_millis() as u32,
            is_video: true,
        });

        completed_gop
    }

    /// Push audio data from RTMP stream
    pub fn push_audio_data(&mut self, data: &Bytes, timestamp: Duration) {
        // Skip audio when waiting for keyframe — no point buffering audio
        // without corresponding video after a reset
        if self.waiting_for_keyframe {
            return;
        }

        // Track the audio codec from the RTMP packet header (high nibble of byte 0).
        if !data.is_empty() {
            self.audio_codec = AudioCodec::from_rtmp_codec_id((data[0] >> 4) & 0x0F);
        }

        if data.len() >= 2 && data[0] >> 4 == 10 && data[1] == 0 {
            self.push_unmeasured(data, false);
            return;
        }

        // Store audio frame with its timestamp
        self.frames.push(MediaFrame {
            data: data.to_vec(),
            timestamp_ms: timestamp.as_millis() as u32,
            is_video: false,
        });
    }

    /// Store a packet without media at the time of the packet before it.
    fn push_unmeasured(&mut self, data: &[u8], is_video: bool) {
        if let Some(timestamp_ms) = self.frames.last().map(|f| f.timestamp_ms) {
            self.frames.push(MediaFrame {
                data: data.to_vec(),
                timestamp_ms,
                is_video,
            });
        }
    }

    /// Check if builder has any data
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Has a GOP begun with its keyframe?
    pub fn is_open(&self) -> bool {
        self.start_pts.is_some()
    }

    /// Build the GOP internally without consuming self. `next` is the time of the keyframe that
    /// completed it, `None` at the end of the stream.
    fn build_internal(&mut self, next: Option<u32>) -> Option<Gop> {
        let start_pts = self.start_pts?;
        let start_dts = self.start_dts?;
        let shape = GopShape::of(&self.frames)?;
        let length = next
            .and_then(|next| shape.follows_on(next))
            .unwrap_or_else(|| shape.length_alone(self.picture_ms));
        self.picture_ms = shape.picture_hint(length).or(self.picture_ms);
        let duration = Duration::from_millis(length.max(1) as u64);

        // Stamp host arrival time once, when the GOP is assembled.
        let arrival_time_us = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_micros() as u64)
            .unwrap_or(0);

        Some(Gop {
            frames: self.frames.clone(),
            pts: start_pts,
            dts: start_dts,
            duration,
            video_codec: self.video_codec,
            audio_codec: self.audio_codec,
            arrival_time_us,
        })
    }

    /// Build the GOP, consuming the builder
    pub fn build(mut self) -> Option<Gop> {
        self.build_internal(None)
    }

    /// Flush any remaining data as a final GOP
    pub fn flush(&mut self) -> Option<Gop> {
        if self.frames.is_empty() {
            return None;
        }
        let gop = self.build_internal(None);
        self.reset();
        gop
    }

    /// Internal reset: clears data but keeps waiting_for_keyframe unchanged.
    /// Used when a keyframe completes a GOP (normal flow — next frame is the keyframe itself).
    fn reset_internal(&mut self) {
        self.frames.clear();
        self.start_pts = None;
        self.start_dts = None;
    }

    /// Full reset: clears data AND sets waiting_for_keyframe.
    /// Used after pause/resume or other disruptions where we need a clean start.
    pub fn reset(&mut self) {
        self.reset_internal();
        self.waiting_for_keyframe = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_gop_contains_timestamp() {
        let mut gop = Gop::new(
            Duration::from_secs(10),
            Duration::from_secs(10),
            Duration::from_secs(2),
        );
        gop.frames.push(MediaFrame {
            data: vec![0; 100],
            timestamp_ms: 10000,
            is_video: true,
        });

        assert!(gop.contains_timestamp(Duration::from_secs(10)));
        assert!(gop.contains_timestamp(Duration::from_secs(11)));
        assert!(!gop.contains_timestamp(Duration::from_secs(12)));
        assert!(!gop.contains_timestamp(Duration::from_secs(9)));
    }

    #[test]
    fn test_gop_builder() {
        let mut builder = GopBuilder::new();

        assert!(builder.is_empty());

        builder.push_nal(&[1, 2, 3], Duration::from_secs(0), Duration::from_secs(0));
        builder.push_nal(&[4, 5, 6], Duration::from_secs(1), Duration::from_secs(1));

        assert!(!builder.is_empty());

        let gop = builder.build().unwrap();
        assert_eq!(gop.frames.len(), 2);
        assert_eq!(gop.pts, Duration::from_secs(0));
    }

    #[test]
    fn test_gop_builder_keyframe_detection() {
        let mut builder = GopBuilder::new();

        // After construction, builder waits for keyframe — inter frames are skipped
        let inter_frame = Bytes::from(vec![0x27, 0x01, 0x00, 0x00]); // 0x27 = (2 << 4) | 7 = inter frame + AVC
        let result = builder.push_video_data(&inter_frame, Duration::from_millis(0));
        assert!(result.is_none());
        assert!(builder.is_empty()); // Inter frame was skipped

        // First keyframe starts accumulating
        let keyframe = Bytes::from(vec![0x17, 0x01, 0x00, 0x00]); // 0x17 = (1 << 4) | 7 = keyframe + AVC
        let result = builder.push_video_data(&keyframe, Duration::from_millis(0));
        assert!(result.is_none()); // No completed GOP (first keyframe)
        assert!(!builder.is_empty());

        // Add inter frames (these should be accepted now)
        let result = builder.push_video_data(&inter_frame, Duration::from_millis(33));
        assert!(result.is_none());
        let result = builder.push_video_data(&inter_frame, Duration::from_millis(66));
        assert!(result.is_none());

        // Next keyframe completes the GOP
        let result = builder.push_video_data(&keyframe, Duration::from_millis(2000));
        assert!(result.is_some());
        let gop = result.unwrap();
        assert_eq!(gop.pts, Duration::from_millis(0));
        assert_eq!(gop.frames.len(), 3); // keyframe + 2 inter frames
    }

    #[test]
    fn test_gop_builder_skips_inter_frames_after_reset() {
        let mut builder = GopBuilder::new();

        // Start with a keyframe
        let keyframe = Bytes::from(vec![0x17, 0x01, 0x00, 0x00]);
        let inter_frame = Bytes::from(vec![0x27, 0x01, 0x00, 0x00]);
        builder.push_video_data(&keyframe, Duration::from_millis(0));
        builder.push_video_data(&inter_frame, Duration::from_millis(33));

        // Reset (simulates pause/resume)
        builder.reset();
        assert!(builder.waiting_for_keyframe);

        // Inter frames after reset should be skipped
        let result = builder.push_video_data(&inter_frame, Duration::from_millis(100));
        assert!(result.is_none());
        assert!(builder.is_empty());

        // Keyframe after reset should be accepted
        let result = builder.push_video_data(&keyframe, Duration::from_millis(200));
        assert!(result.is_none()); // No completed GOP yet (first frame)
        assert!(!builder.is_empty());
        assert!(!builder.waiting_for_keyframe);
    }

    const HEADER: [u8; 5] = [0x17, 0x00, 0, 0, 0];
    const KEY: [u8; 5] = [0x17, 0x01, 0, 0, 0];
    const INTER: [u8; 5] = [0x27, 0x01, 0, 0, 0];

    fn video(builder: &mut GopBuilder, data: [u8; 5], ms: u64) -> Option<Gop> {
        builder.push_video_data(&Bytes::from(data.to_vec()), Duration::from_millis(ms))
    }

    /// Feeds `seconds` of steady footage and returns every group, the last one flushed.
    fn feed(rate: (u64, u64), group: u64, seconds: u64, first_ms: u64) -> Vec<Gop> {
        let mut builder = GopBuilder::new();
        let mut gops = Vec::new();
        for n in 0..seconds * rate.0 / rate.1 {
            let ms = (first_ms + (n * 1000 * rate.1 + rate.0 / 2) / rate.0) as u32;
            let data = if n % group == 0 { KEY } else { INTER };
            gops.extend(video(&mut builder, data, u64::from(ms)));
        }
        gops.extend(builder.flush());
        gops
    }

    fn total_ms(gops: &[Gop]) -> u128 {
        gops.iter().map(|g| g.duration.as_millis()).sum()
    }

    #[test]
    fn ten_minutes_of_recording_count_as_ten_minutes() {
        // Before: 600 groups of 966 ms, so 579,600 ms.
        for (rate, group) in [
            ((30, 1), 30),
            ((30, 1), 60),
            ((60, 1), 60),
            ((30_000, 1001), 30),
            ((30_000, 1001), 60),
        ] {
            let gops = feed(rate, group, 600, 0);
            let total = total_ms(&gops);
            assert!(
                total.abs_diff(600_000) <= 34,
                "{rate:?} in groups of {group}: {total} ms"
            );
        }
        assert_eq!(total_ms(&feed((30, 1), 30, 7260, 0)), 7_260_000);
    }

    #[test]
    fn a_wrap_of_the_rtmp_clock_does_not_change_the_length() {
        let gops = feed((30, 1), 30, 10, u64::from(u32::MAX) - 4_499);
        assert_eq!(gops.len(), 10);
        assert_eq!(total_ms(&gops), 10_000);
    }

    #[test]
    fn uneven_pictures_keep_their_real_length() {
        let mut builder = GopBuilder::new();
        for (data, ms) in [(KEY, 0), (INTER, 40), (INTER, 200), (INTER, 230)] {
            assert!(video(&mut builder, data, ms).is_none());
        }
        let gop = video(&mut builder, KEY, 410).unwrap();
        assert_eq!(gop.duration, Duration::from_millis(410));
        // At the end only the step before the last picture is known.
        for ms in [500, 520] {
            video(&mut builder, INTER, ms);
        }
        assert_eq!(builder.flush().unwrap().duration.as_millis(), 130);
    }

    #[test]
    fn a_break_ends_a_group_with_its_own_last_picture() {
        let mut builder = GopBuilder::new();
        video(&mut builder, KEY, 0);
        for n in 1..30 {
            video(&mut builder, INTER, (n * 1000 + 15) / 30);
        }
        let gop = video(&mut builder, KEY, 3_000).unwrap();
        assert_eq!(gop.duration, Duration::from_millis(1000));

        // Dropped pictures while the sound goes on are not a break.
        video(&mut builder, INTER, 3_033);
        for ms in (3_000..5_000).step_by(20) {
            builder.push_audio_data(
                &Bytes::from_static(&[0xAF, 1, 1]),
                Duration::from_millis(ms),
            );
        }
        let gop = video(&mut builder, KEY, 5_000).unwrap();
        assert_eq!(gop.duration, Duration::from_millis(2000));
    }

    #[test]
    fn headers_and_the_end_mark_are_no_footage() {
        let mut builder = GopBuilder::new();
        assert!(video(&mut builder, HEADER, 0).is_none());
        // Before: a group of its own that counted as two seconds.
        assert!(video(&mut builder, KEY, 0).is_none());
        video(&mut builder, INTER, 33);
        video(&mut builder, INTER, 67);
        assert!(video(&mut builder, [0x17, 0x02, 0, 0, 0], 67).is_none());
        let gop = builder.flush().unwrap();
        assert_eq!(gop.frames.len(), 5);
        assert_eq!(gop.duration, Duration::from_millis(101));
        assert_eq!(gop.first_to_last_picture(), Duration::from_millis(67));
        assert!(builder.flush().is_none());
    }

    #[test]
    fn a_lone_picture_lasts_until_the_next_one() {
        let mut builder = GopBuilder::new();
        video(&mut builder, KEY, 0);
        assert_eq!(
            video(&mut builder, KEY, 40).unwrap().duration.as_millis(),
            40
        );
        assert_eq!(builder.flush().unwrap().duration.as_millis(), 40);
    }

    #[test]
    fn a_header_neither_opens_nor_closes_nor_measures_a_group() {
        let mut builder = GopBuilder::new();
        // A relay sends its headers with time 0 and then goes on in the middle of a group.
        assert!(video(&mut builder, HEADER, 0).is_none());
        assert!(video(&mut builder, INTER, 50_000).is_none());
        assert!(builder.is_empty(), "a picture without its keyframe");
        video(&mut builder, KEY, 50_500);
        builder.push_audio_data(&Bytes::from_static(&[0xAF, 0, 1]), Duration::ZERO);
        for n in 1..30 {
            video(&mut builder, INTER, 50_500 + (n * 1000 + 15) / 30);
        }
        assert!(
            video(&mut builder, HEADER, 0).is_none(),
            "closed by a header"
        );
        let first = video(&mut builder, KEY, 51_500).unwrap();
        assert_eq!(first.pts.as_millis(), 50_500);
        assert_eq!(first.duration.as_millis(), 1000);
        assert_eq!(first.frames.len(), 32);
        assert!(first.frames.iter().all(|f| f.timestamp_ms >= 50_500));
        let second = builder.flush().unwrap();
        assert_eq!(second.frames[0].data, HEADER);
        assert_eq!(second.frames[0].timestamp_ms, 51_500);
    }

    #[test]
    fn a_picture_that_stands_counts_once() {
        let sound = |builder: &mut GopBuilder, from: u64, to: u64| {
            for ms in (from..to).step_by(20) {
                builder.push_audio_data(
                    &Bytes::from_static(&[0xAF, 1, 1]),
                    Duration::from_millis(ms),
                );
            }
        };
        // The stream ends two minutes after the last picture, while the sound went on.
        let mut builder = GopBuilder::new();
        video(&mut builder, KEY, 0);
        video(&mut builder, INTER, 33);
        sound(&mut builder, 0, 120_000);
        assert_eq!(builder.flush().unwrap().duration.as_millis(), 120_000);

        // The picture changes once more after two minutes.
        let mut builder = GopBuilder::new();
        video(&mut builder, KEY, 0);
        sound(&mut builder, 0, 120_000);
        video(&mut builder, INTER, 120_000);
        assert_eq!(builder.flush().unwrap().duration.as_millis(), 120_033);

        // A stall before the last picture of a group.
        let mut builder = GopBuilder::new();
        for (data, ms) in [(KEY, 0), (INTER, 33), (INTER, 67), (INTER, 2_067)] {
            video(&mut builder, data, ms);
        }
        assert_eq!(builder.flush().unwrap().duration.as_millis(), 2_101);
    }

    #[test]
    fn a_clock_that_steps_back_gives_no_negative_length() {
        let mut builder = GopBuilder::new();
        for (data, ms) in [(KEY, 1_000), (INTER, 1_033), (INTER, 1_067)] {
            video(&mut builder, data, ms);
        }
        let gop = video(&mut builder, KEY, 1_020).unwrap();
        assert_eq!(gop.duration.as_millis(), 101);
        assert_eq!(builder.flush().unwrap().duration.as_millis(), 34);
    }

    /// The picture stood while the sound went on, and then the clock stepped back into that sound.
    #[test]
    fn a_step_back_into_the_last_sound_is_a_break() {
        let mut builder = GopBuilder::new();
        video(&mut builder, KEY, 0);
        video(&mut builder, INTER, 33);
        for ms in (0..3_000).step_by(20) {
            builder.push_audio_data(
                &Bytes::from_static(&[0xAF, 1, 1]),
                Duration::from_millis(ms),
            );
        }
        let gop = video(&mut builder, KEY, 1_000).unwrap();
        assert_eq!(gop.duration.as_millis(), 3_000);
        assert_eq!(GopShape::of(&gop.frames).unwrap().follows_on(1_000), None);
        // A packet of sound that was sent a little early is no break.
        assert_eq!(
            GopShape::of(&gop.frames).unwrap().follows_on(2_970),
            Some(2_970)
        );
    }

    #[test]
    fn the_keyframe_of_a_group_is_not_its_header() {
        let mut builder = GopBuilder::new();
        video(&mut builder, HEADER, 0);
        video(&mut builder, KEY, 0);
        let gop = builder.flush().unwrap();
        assert_eq!(gop.frames[0].data, HEADER);
        assert_eq!(gop.keyframe().unwrap().data, KEY);
    }
}
