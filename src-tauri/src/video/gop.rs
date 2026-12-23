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

    /// Duration of this GOP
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
    last_pts: Option<Duration>,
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
            last_pts: None,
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
        self.last_pts = Some(pts);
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
        let is_keyframe = frame_type == 1;

        // After reset, skip inter frames until we see a keyframe.
        // Inter frames (P-frames) reference previous frames that don't exist
        // after a reset, so including them creates undecodable GOPs.
        if self.waiting_for_keyframe && !is_keyframe {
            // Skip sequence headers (frame_type 1, codec_id 7, packet_type 0)
            // but drop inter frames
            if data[1] != 0x00 {
                tracing::debug!(
                    "Skipping inter frame at {}ms (waiting for keyframe after reset)",
                    timestamp.as_millis()
                );
                return None;
            }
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

        // If this is a keyframe and we have existing data, complete the current GOP
        let completed_gop = if is_keyframe && !self.frames.is_empty() {
            let gop = self.build_internal();
            self.reset_internal(); // Use internal reset that doesn't set waiting_for_keyframe
            gop
        } else {
            None
        };

        // Start tracking if this is our first data
        if self.start_pts.is_none() {
            self.start_pts = Some(timestamp);
            self.start_dts = Some(timestamp);
        }
        self.last_pts = Some(timestamp);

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

        // Store audio frame with its timestamp
        self.frames.push(MediaFrame {
            data: data.to_vec(),
            timestamp_ms: timestamp.as_millis() as u32,
            is_video: false,
        });
    }

    /// Check if builder has any data
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Build the GOP internally without consuming self
    fn build_internal(&self) -> Option<Gop> {
        let start_pts = self.start_pts?;
        let start_dts = self.start_dts?;
        let last_pts = self.last_pts?;

        let duration = if last_pts > start_pts {
            last_pts - start_pts
        } else {
            Duration::from_millis(2000)
        };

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
    pub fn build(self) -> Option<Gop> {
        self.build_internal()
    }

    /// Flush any remaining data as a final GOP
    pub fn flush(&mut self) -> Option<Gop> {
        if self.frames.is_empty() {
            return None;
        }
        let gop = self.build_internal();
        self.reset();
        gop
    }

    /// Internal reset: clears data but keeps waiting_for_keyframe unchanged.
    /// Used when a keyframe completes a GOP (normal flow — next frame is the keyframe itself).
    fn reset_internal(&mut self) {
        self.frames.clear();
        self.start_pts = None;
        self.start_dts = None;
        self.last_pts = None;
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
}
