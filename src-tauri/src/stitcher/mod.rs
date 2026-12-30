//! Video Stitcher Module
//!
//! Handles exporting kept GOPs to a single seamless output file.
//! Uses FFmpeg CLI for remuxing (no re-encoding).
//!
//! Also provides fMP4 segment generation for in-app MSE live preview.

pub mod clock;
pub mod fmp4;
pub mod remux;
pub mod sound;
pub mod work;

pub use clock::{GopOrigin, GopTimes, OutputClock, RecordedIn};
pub use remux::{
    export_gops_with_chapters, export_gops_with_chapters_and_overwrite, export_to_file,
    GroupReader, OutputChapter, StitcherError,
};
