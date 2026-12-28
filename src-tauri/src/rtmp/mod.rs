//! RTMP Server Module
//!
//! Receives H.264 video stream from OBS and feeds GOPs into the ring buffer.

pub mod dvr;
mod server;

pub use dvr::DvrFeed;

pub use server::{gop_generation_is_current, CameraTurn, RtmpEvent, RtmpServer};
