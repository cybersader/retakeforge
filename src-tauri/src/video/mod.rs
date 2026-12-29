//! Video Processing Module
//!
//! Handles H.264 parsing, keyframe detection, and segment manipulation.

mod gop;
mod keyframe;

#[allow(unused_imports)]
pub use gop::{
    is_media_packet, ms_since, AudioCodec, Gop, GopBuilder, GopShape, MediaFrame, VideoCodec,
};
// These are available for future use
#[allow(unused_imports)]
pub use keyframe::{is_keyframe, KeyframeDetector};

use thiserror::Error;

/// Errors that can occur during video processing
#[derive(Debug, Error)]
pub enum VideoError {
    #[error("Invalid NAL unit")]
    InvalidNal,

    #[error("No keyframe found")]
    NoKeyframe,

    #[error("Corrupted video data")]
    CorruptedData,

    #[error("Unsupported codec: {0}")]
    UnsupportedCodec(String),

    #[error("FFmpeg error: {0}")]
    Ffmpeg(String),
}

/// H.264 NAL unit types (relevant subset)
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum NalType {
    /// Non-IDR slice (P or B frame)
    NonIdrSlice = 1,

    /// IDR slice (I-frame / keyframe)
    IdrSlice = 5,

    /// Sequence Parameter Set
    Sps = 7,

    /// Picture Parameter Set
    Pps = 8,

    /// Access Unit Delimiter
    Aud = 9,

    /// Unknown type
    Unknown,
}

impl From<u8> for NalType {
    fn from(byte: u8) -> Self {
        let nal_type = byte & 0x1F;
        match nal_type {
            1 => NalType::NonIdrSlice,
            5 => NalType::IdrSlice,
            7 => NalType::Sps,
            8 => NalType::Pps,
            9 => NalType::Aud,
            _ => NalType::Unknown,
        }
    }
}
