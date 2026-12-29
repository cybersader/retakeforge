//! Remuxing Implementation
//!
//! Exports GOPs to a seamless output file through the selected media engine.

use crate::buffer::GopBuffer;
pub use crate::media_backend::OutputChapter;
use crate::media_backend::{self, MediaBackend};
use crate::segment::SessionMetadata;
use crate::video::Gop;
use std::io::Write;
use std::path::{Path, PathBuf};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum StitcherError {
    #[error("No GOPs to export")]
    NoData,

    #[error("FFmpeg not found. Please install FFmpeg and add it to PATH.")]
    FfmpegNotFound,

    #[error("FFmpeg failed: {0}")]
    FfmpegError(String),

    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Invalid output path")]
    InvalidPath,

    #[error(transparent)]
    Publication(#[from] anyhow::Error),
}

impl StitcherError {
    /// Diagnostics (including FFmpeg's stderr) stay in the log, never in the action bar.
    pub fn user_message(&self) -> String {
        use std::io::ErrorKind;
        let kind = match self {
            Self::FfmpegNotFound => return self.to_string(),
            // Direct I/O writes the intermediate FLV and chapter files. The
            // destination stage and rename go through Publication instead.
            Self::Io(error) => {
                return match error.kind() {
                    ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
                        "The system drive is full. Free space for temporary files and try again."
                    }
                    _ => "Could not prepare the video for export. Check the log for details.",
                }
                .to_owned()
            }
            Self::Publication(error) => {
                if error.is::<media_backend::PlaybackFailure>() {
                    return media_backend::PLAYBACK_FAILURE.to_owned();
                }
                if let Some(reason) = error.downcast_ref::<media_backend::DestinationAppeared>() {
                    return reason.to_string();
                }
                let io = error.downcast_ref::<std::io::Error>();
                #[cfg(windows)]
                if matches!(io.and_then(std::io::Error::raw_os_error), Some(32 | 33)) {
                    return "The video is open in another program.".to_owned();
                }
                io.map(std::io::Error::kind)
            }
            Self::FfmpegError(stderr) => ffmpeg_write_error(stderr),
            _ => None,
        };
        match kind {
            Some(ErrorKind::StorageFull | ErrorKind::QuotaExceeded) => {
                "The drive is full. Choose another drive."
            }
            Some(ErrorKind::PermissionDenied | ErrorKind::ReadOnlyFilesystem) => {
                "Can't write here. Choose another name or folder."
            }
            Some(ErrorKind::NotFound) if matches!(self, Self::Publication(_)) => {
                "The destination is gone. Choose another location."
            }
            Some(ErrorKind::NotFound) => {
                "FFmpeg could not find a file it needed. Try exporting again."
            }
            _ => "Could not save the video. Check the log for details.",
        }
        .to_owned()
    }
}

fn ffmpeg_write_error(stderr: &str) -> Option<std::io::ErrorKind> {
    use std::io::ErrorKind;
    let text = stderr.to_ascii_lowercase();
    if text.contains("no space left")
        || text.contains("disk full")
        || text.contains("disk quota exceeded")
    {
        Some(ErrorKind::StorageFull)
    } else if text.contains("permission denied") || text.contains("read-only file system") {
        Some(ErrorKind::PermissionDenied)
    } else if text.contains("no such file or directory") {
        Some(ErrorKind::NotFound)
    } else if text.contains("error writing")
        || text.contains("error closing file")
        || text.contains("error muxing a packet")
        || text.contains("input/output error")
    {
        Some(ErrorKind::Other)
    } else {
        None
    }
}

pub struct ExportedFile {
    pub path: PathBuf,
    pub warning: Option<&'static str>,
}

/// Export GOPs to an output file with optional chapter markers
pub fn export_to_file(
    gops: Vec<Gop>,
    avc_sequence_header: Option<Vec<u8>>,
    aac_sequence_header: Option<Vec<u8>>,
    output_path: &Path,
    backend: MediaBackend,
) -> Result<ExportedFile, StitcherError> {
    if gops.is_empty() {
        return Err(StitcherError::NoData);
    }
    if backend == MediaBackend::FfmpegCli && !is_ffmpeg_available() {
        return Err(StitcherError::FfmpegNotFound);
    }

    let output_path = output_path.to_path_buf();

    // Create temp directory for intermediate file
    let temp_dir = media_backend::export_scratch_dir("retakeforge-export-", None)?;

    // Count total frames
    let total_frames: usize = gops.iter().map(|g| g.frames.len()).sum();
    tracing::info!(
        "Exporting {} GOPs ({} frames) to {:?}",
        gops.len(),
        total_frames,
        output_path
    );

    // Write all frames to a single FLV file
    let flv_path = temp_dir.path().join("combined.flv");
    write_combined_flv(&gops, avc_sequence_header, aac_sequence_header, &flv_path)?;

    let flv_size = std::fs::metadata(&flv_path)?.len();
    tracing::info!("Wrote combined FLV: {} bytes", flv_size);

    // Generate chapter metadata file for GOP boundaries
    let metadata_path = temp_dir.path().join("chapters.txt");
    let requested_chapters = write_chapter_metadata(&gops, &metadata_path)?;

    // Remux FLV to the output with chapters.
    let warning = media_backend::export(
        backend,
        &flv_path,
        &metadata_path,
        &requested_chapters,
        &output_path,
        |destination| run_ffmpeg_remux(&flv_path, &metadata_path, destination),
    )?;

    tracing::info!("Export complete: {:?}", output_path);
    Ok(ExportedFile {
        path: output_path,
        warning,
    })
}

/// Export a pre-assembled GOP sequence with explicit chapters for `export_project`:
/// the caller walks the derived EDL (all shipping takes in order) and resolves each take's
/// buffer range to GOPs; chapters come from the EDL (segment starts and promoted markers)
/// in output time rather than per-GOP numbering.
pub fn export_gops_with_chapters(
    gops: Vec<Gop>,
    avc_sequence_header: Option<Vec<u8>>,
    aac_sequence_header: Option<Vec<u8>>,
    chapters: &[OutputChapter],
    output_path: &Path,
    backend: MediaBackend,
) -> Result<ExportedFile, StitcherError> {
    if gops.is_empty() {
        return Err(StitcherError::NoData);
    }
    if backend == MediaBackend::FfmpegCli && !is_ffmpeg_available() {
        return Err(StitcherError::FfmpegNotFound);
    }

    let output_path = output_path.to_path_buf();
    let temp_dir = media_backend::export_scratch_dir("retakeforge-export-", None)?;

    let total_frames: usize = gops.iter().map(|g| g.frames.len()).sum();
    tracing::info!(
        "Exporting project cut: {} GOPs ({} frames), {} chapters → {:?}",
        gops.len(),
        total_frames,
        chapters.len(),
        output_path
    );

    let flv_path = temp_dir.path().join("project.flv");
    write_combined_flv(&gops, avc_sequence_header, aac_sequence_header, &flv_path)?;

    let metadata_path = temp_dir.path().join("project-chapters.txt");
    let mut content = String::from(";FFMETADATA1\n");
    let mut requested_chapters = Vec::with_capacity(chapters.len());
    for c in chapters {
        let title = c.title.replace(['\n', '\r'], " ");
        // ffmetadata requires END > START; clamp degenerate chapters to 1ms.
        let end = c.end_ms.max(c.start_ms + 1);
        requested_chapters.push(OutputChapter {
            start_ms: c.start_ms,
            end_ms: end,
            title: title.clone(),
        });
        content.push_str(&format!(
            "\n[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={}\n",
            c.start_ms, end, title
        ));
    }
    std::fs::write(&metadata_path, &content)?;

    let warning = media_backend::export(
        backend,
        &flv_path,
        &metadata_path,
        &requested_chapters,
        &output_path,
        |destination| run_ffmpeg_remux(&flv_path, &metadata_path, destination),
    )?;
    tracing::info!("Project export complete: {:?}", output_path);
    Ok(ExportedFile {
        path: output_path,
        warning,
    })
}

/// Export using session metadata (segments + active takes)
/// Each segment's active take is resolved to GOPs from the buffer.
/// Chapter metadata uses segment labels instead of generic numbering.
pub fn export_session<B: GopBuffer>(
    session: &SessionMetadata,
    buffer: &B,
    avc_sequence_header: Option<Vec<u8>>,
    aac_sequence_header: Option<Vec<u8>>,
    output_path: &Path,
    backend: MediaBackend,
) -> Result<ExportedFile, StitcherError> {
    let export_takes = session.get_export_sequence();
    if export_takes.is_empty() {
        return Err(StitcherError::NoData);
    }
    if backend == MediaBackend::FfmpegCli && !is_ffmpeg_available() {
        return Err(StitcherError::FfmpegNotFound);
    }

    let output_path = output_path.to_path_buf();

    // Resolve each active take to its GOPs from the buffer
    let all_summaries = buffer.get_gop_summaries();
    let mut export_gops: Vec<Gop> = Vec::new();
    let mut segment_labels: Vec<String> = Vec::new();
    let mut segment_gop_counts: Vec<usize> = Vec::new();

    for take in &export_takes {
        let start = take.start_pts_ms.unwrap_or(0);
        let end = take.end_pts_ms.unwrap_or(u64::MAX);

        // Find matching GOP indices in the buffer
        let matching_indices: Vec<usize> = all_summaries
            .iter()
            .enumerate()
            .filter(|(_, s)| s.pts_ms >= start && s.pts_ms <= end)
            .map(|(i, _)| i)
            .collect();

        if matching_indices.is_empty() {
            tracing::warn!(
                "Take {} (segment {}) has no GOPs in buffer (pts {}..{})",
                take.id,
                take.segment_id,
                start,
                end
            );
            continue;
        }

        // Get the actual GOPs from buffer
        let all_gops = buffer.get_kept_gops();
        let take_gops: Vec<Gop> = matching_indices
            .iter()
            .filter_map(|&i| all_gops.get(i).cloned())
            .collect();

        let gop_count = take_gops.len();

        // Find the segment label
        let label = session
            .segments
            .iter()
            .find(|s| s.id == take.segment_id)
            .map(|s| SessionMetadata::segment_display_label(s))
            .unwrap_or_else(|| format!("Segment {}", take.segment_id));

        tracing::info!(
            "Export: {} → {} GOPs from take {}",
            label,
            gop_count,
            take.id
        );

        segment_labels.push(label);
        segment_gop_counts.push(gop_count);
        export_gops.extend(take_gops);
    }

    if export_gops.is_empty() {
        return Err(StitcherError::NoData);
    }

    let temp_dir = media_backend::export_scratch_dir("retakeforge-export-", None)?;

    // Write combined FLV
    let flv_path = temp_dir.path().join("combined.flv");
    write_combined_flv(
        &export_gops,
        avc_sequence_header,
        aac_sequence_header,
        &flv_path,
    )?;

    // Write chapter metadata using segment labels
    let metadata_path = temp_dir.path().join("chapters.txt");
    let requested_chapters = write_session_chapter_metadata(
        &export_gops,
        &segment_labels,
        &segment_gop_counts,
        &metadata_path,
    )?;

    let warning = media_backend::export(
        backend,
        &flv_path,
        &metadata_path,
        &requested_chapters,
        &output_path,
        |destination| run_ffmpeg_remux(&flv_path, &metadata_path, destination),
    )?;

    tracing::info!("Session export complete: {:?}", output_path);
    Ok(ExportedFile {
        path: output_path,
        warning,
    })
}

/// Write FFMETADATA chapters using segment labels from session metadata
fn write_session_chapter_metadata(
    gops: &[Gop],
    segment_labels: &[String],
    segment_gop_counts: &[usize],
    path: &Path,
) -> Result<Vec<OutputChapter>, StitcherError> {
    let mut content = String::from(";FFMETADATA1\n");
    let mut requested_chapters = Vec::new();
    let mut time_ms: u64 = 1;
    let mut gop_index = 0;

    for (seg_idx, (label, &gop_count)) in segment_labels.iter().zip(segment_gop_counts).enumerate()
    {
        let start_ms = time_ms;

        // Sum the duration of all GOPs in this segment
        for _ in 0..gop_count {
            if gop_index >= gops.len() {
                break;
            }
            let gop = &gops[gop_index];
            let gop_min_ts = gop
                .frames
                .iter()
                .map(|f| f.timestamp_ms as u64)
                .min()
                .unwrap_or(0);
            let gop_max_ts = gop
                .frames
                .iter()
                .map(|f| f.timestamp_ms as u64)
                .max()
                .unwrap_or(0);
            time_ms += gop_max_ts.saturating_sub(gop_min_ts) + 1;
            gop_index += 1;
        }

        let end_ms = time_ms.saturating_sub(1);
        requested_chapters.push(OutputChapter {
            start_ms,
            end_ms,
            title: label.clone(),
        });
        content.push_str(&format!(
            "\n[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={}\n",
            start_ms, end_ms, label
        ));

        tracing::debug!(
            "Chapter {}: '{}' {}ms-{}ms ({} GOPs)",
            seg_idx + 1,
            label,
            start_ms,
            end_ms,
            gop_count
        );
    }

    std::fs::write(path, &content)?;
    tracing::info!(
        "Wrote session chapter metadata: {} chapters to {:?}",
        segment_labels.len(),
        path
    );
    Ok(requested_chapters)
}

/// Check if FFmpeg is available in PATH
pub fn is_ffmpeg_available() -> bool {
    crate::host_command::host_command("ffmpeg")
        .arg("-version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Frame with normalized timestamp for export
struct NormalizedFrame<'a> {
    data: &'a [u8],
    normalized_ts: u32,
    is_video: bool,
}

/// Write all GOPs to a single FLV file with CONTINUOUS timestamps
/// This fixes the issue where rewinding creates timestamp gaps
fn write_combined_flv(
    gops: &[Gop],
    avc_sequence_header: Option<Vec<u8>>,
    aac_sequence_header: Option<Vec<u8>>,
    path: &Path,
) -> Result<(), StitcherError> {
    let mut file = std::fs::File::create(path)?;

    // FLV Header
    file.write_all(b"FLV")?; // Signature
    file.write_all(&[0x01])?; // Version 1
    file.write_all(&[0x05])?; // Flags: audio + video
    file.write_all(&[0x00, 0x00, 0x00, 0x09])?; // Header size: 9
    file.write_all(&[0x00, 0x00, 0x00, 0x00])?; // Previous tag size 0

    // Write sequence headers FIRST (at timestamp 0)
    // These are required for the decoder to understand the stream format
    if let Some(ref avc_header) = avc_sequence_header {
        tracing::info!(
            "Writing AVC sequence header ({} bytes) at ts 0",
            avc_header.len()
        );
        write_flv_tag(&mut file, 0x09, avc_header, 0)?;
    } else {
        tracing::warn!("No AVC sequence header - video may not decode correctly");
    }

    if let Some(ref aac_header) = aac_sequence_header {
        tracing::info!(
            "Writing AAC sequence header ({} bytes) at ts 0",
            aac_header.len()
        );
        write_flv_tag(&mut file, 0x08, aac_header, 0)?;
    }

    // Process each GOP and normalize timestamps to be continuous
    // This is critical: after rewind, GOPs may have gaps in timestamps
    // e.g., GOP 0 at 0ms, GOP 1 at 16666ms - we need to close that gap

    let mut normalized_frames: Vec<NormalizedFrame> = Vec::new();
    // Start at 1ms to avoid collision with sequence headers at ts 0
    let mut output_time_ms: u32 = 1;

    for (i, gop) in gops.iter().enumerate() {
        if gop.frames.is_empty() {
            continue;
        }

        // Find the timestamp range within this GOP
        let gop_min_ts = gop.frames.iter().map(|f| f.timestamp_ms).min().unwrap_or(0);
        let gop_max_ts = gop.frames.iter().map(|f| f.timestamp_ms).max().unwrap_or(0);
        let video_frames = gop.frames.iter().filter(|f| f.is_video).count();
        let audio_frames = gop.frames.iter().filter(|f| !f.is_video).count();

        tracing::info!(
            "GOP {}: {} video + {} audio frames, original ts {}ms-{}ms → output starts at {}ms",
            i,
            video_frames,
            audio_frames,
            gop_min_ts,
            gop_max_ts,
            output_time_ms
        );

        // For each frame in this GOP, calculate its normalized timestamp
        // offset = frame's position relative to GOP start + where this GOP starts in output
        for frame in &gop.frames {
            let frame_offset_within_gop = frame.timestamp_ms.saturating_sub(gop_min_ts);
            let normalized_ts = output_time_ms + frame_offset_within_gop;

            normalized_frames.push(NormalizedFrame {
                data: &frame.data,
                normalized_ts,
                is_video: frame.is_video,
            });
        }

        // Move output timeline forward by this GOP's duration
        // Use the actual timestamp span, not the declared duration
        let gop_span = gop_max_ts.saturating_sub(gop_min_ts);
        output_time_ms += gop_span;

        // Add a small gap (1ms) between GOPs to avoid timestamp collision
        output_time_ms += 1;
    }

    // Sort normalized frames by their new timestamps
    normalized_frames.sort_by_key(|f| f.normalized_ts);

    // Log final output info
    let video_count = normalized_frames.iter().filter(|f| f.is_video).count();
    let audio_count = normalized_frames.iter().filter(|f| !f.is_video).count();
    let final_duration = normalized_frames
        .last()
        .map(|f| f.normalized_ts)
        .unwrap_or(0);

    tracing::info!(
        "Output: {} video + {} audio = {} frames, continuous timestamps 0ms-{}ms ({:.2}s)",
        video_count,
        audio_count,
        normalized_frames.len(),
        final_duration,
        final_duration as f32 / 1000.0
    );

    // Write each frame with its normalized timestamp
    for frame in &normalized_frames {
        let tag_type = if frame.is_video { 0x09 } else { 0x08 };
        write_flv_tag(&mut file, tag_type, frame.data, frame.normalized_ts)?;
    }

    Ok(())
}

/// Write an FLV tag
fn write_flv_tag(
    file: &mut std::fs::File,
    tag_type: u8,
    data: &[u8],
    timestamp_ms: u32,
) -> Result<(), StitcherError> {
    let data_size = data.len() as u32;

    // Tag type (1 byte): 8 = audio, 9 = video
    file.write_all(&[tag_type])?;

    // Data size (3 bytes, big-endian)
    file.write_all(&[
        ((data_size >> 16) & 0xFF) as u8,
        ((data_size >> 8) & 0xFF) as u8,
        (data_size & 0xFF) as u8,
    ])?;

    // Timestamp (3 bytes lower) + timestamp extended (1 byte upper)
    file.write_all(&[
        ((timestamp_ms >> 16) & 0xFF) as u8,
        ((timestamp_ms >> 8) & 0xFF) as u8,
        (timestamp_ms & 0xFF) as u8,
        ((timestamp_ms >> 24) & 0xFF) as u8,
    ])?;

    // Stream ID (3 bytes, always 0)
    file.write_all(&[0x00, 0x00, 0x00])?;

    // Tag data
    file.write_all(data)?;

    // Previous tag size (4 bytes, big-endian) = 11 (header) + data_size
    let prev_tag_size = 11 + data_size;
    file.write_all(&prev_tag_size.to_be_bytes())?;

    Ok(())
}

/// Write FFMETADATA chapter file for GOP boundaries
/// DaVinci Resolve and other editors read these as timeline markers
fn write_chapter_metadata(gops: &[Gop], path: &Path) -> Result<Vec<OutputChapter>, StitcherError> {
    let mut content = String::from(";FFMETADATA1\n");

    let mut requested_chapters = Vec::new();
    let mut time_ms: u64 = 1; // Start at 1ms (after sequence headers at 0)

    for (i, gop) in gops.iter().enumerate() {
        let start_ms = time_ms;
        let gop_min_ts = gop
            .frames
            .iter()
            .map(|f| f.timestamp_ms as u64)
            .min()
            .unwrap_or(0);
        let gop_max_ts = gop
            .frames
            .iter()
            .map(|f| f.timestamp_ms as u64)
            .max()
            .unwrap_or(0);
        let gop_span = gop_max_ts.saturating_sub(gop_min_ts);
        let end_ms = start_ms + gop_span;
        requested_chapters.push(OutputChapter {
            start_ms,
            end_ms,
            title: format!("Segment {}", i + 1),
        });

        content.push_str(&format!(
            "\n[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle=Segment {}\n",
            start_ms,
            end_ms,
            i + 1
        ));

        time_ms = end_ms + 1;
    }

    std::fs::write(path, &content)?;
    tracing::info!(
        "Wrote chapter metadata: {} chapters to {:?}",
        gops.len(),
        path
    );
    Ok(requested_chapters)
}

/// Run FFmpeg to remux FLV to output format with chapter metadata
pub(crate) fn run_ffmpeg_remux(
    input: &Path,
    metadata: &Path,
    output: &Path,
) -> Result<(), StitcherError> {
    tracing::info!(
        "Running FFmpeg remux: {:?} -> {:?} (with chapters)",
        input,
        output
    );

    let result = crate::host_command::host_command("ffmpeg")
        .args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-y", // Overwrite only our private stage
            "-i",
            input.to_str().unwrap_or(""),
            "-i",
            metadata.to_str().unwrap_or(""),
            "-map_metadata",
            "1", // Use metadata from second input
            "-c",
            "copy", // Copy streams (no re-encode)
            "-movflags",
            "+faststart", // MP4 web optimization
            output.to_str().unwrap_or(""),
        ])
        .output()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                StitcherError::FfmpegNotFound
            } else {
                error.into()
            }
        })?;

    // Some FFmpeg builds report a failed trailer or close only on stderr.
    let stderr = String::from_utf8_lossy(&result.stderr);
    // A stream-copy input diagnostic alone must not bypass the fallback playback check.
    if !result.status.success() || ffmpeg_write_error(&stderr).is_some() {
        tracing::error!("FFmpeg stderr: {}", stderr);
        return Err(StitcherError::FfmpegError(stderr.to_string()));
    }
    if !stderr.is_empty() {
        tracing::debug!("FFmpeg diagnostics: {}", stderr);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::MediaFrame;
    use std::time::Duration;

    #[test]
    fn write_failures_are_distinct_from_input_diagnostics() {
        assert!(ffmpeg_write_error("Error writing trailer: Broken pipe").is_some());
        assert!(ffmpeg_write_error("Error closing file: Input/output error").is_some());
        assert!(
            ffmpeg_write_error("[aac] Input buffer exhausted before END element found").is_none()
        );
    }

    #[test]
    fn export_diagnostics_stay_out_of_the_message() {
        let stderr = "ffmpeg version ...\nError writing trailer: No space left on device";
        let full = StitcherError::FfmpegError(stderr.into());
        assert_eq!(
            full.user_message(),
            "The drive is full. Choose another drive."
        );
        let io = std::io::Error::from(std::io::ErrorKind::StorageFull);
        assert_eq!(
            StitcherError::Publication(io.into()).user_message(),
            full.user_message()
        );
        assert!(StitcherError::FfmpegError("Permission denied".into())
            .user_message()
            .contains("another name or folder"));
        assert!(!StitcherError::FfmpegError("private file path".into())
            .user_message()
            .contains("private"));
    }

    #[test]
    fn export_temporary_space_is_not_destination_space() {
        for kind in [
            std::io::ErrorKind::StorageFull,
            std::io::ErrorKind::QuotaExceeded,
        ] {
            let message = StitcherError::Io(kind.into()).user_message();
            assert!(message.contains("system drive is full"));
            assert!(!message.contains("another drive"));
        }
    }

    #[test]
    fn export_missing_input_is_not_a_missing_destination() {
        let error =
            StitcherError::FfmpegError("/private/input.flv: No such file or directory".into());
        assert!(!error.user_message().contains("destination"));
        assert!(!error.user_message().contains("private"));
    }

    #[cfg(windows)]
    #[test]
    fn export_sharing_violations_explain_the_open_video() {
        for code in [32, 33] {
            let error = StitcherError::Publication(std::io::Error::from_raw_os_error(code).into());
            assert_eq!(
                error.user_message(),
                "The video is open in another program."
            );
        }
    }

    fn make_test_gop() -> Gop {
        let mut gop = Gop::new(
            Duration::from_secs(0),
            Duration::from_secs(0),
            Duration::from_secs(2),
        );
        // Add a keyframe
        gop.frames.push(MediaFrame {
            data: vec![0x17, 0x00, 0x00, 0x00, 0x00],
            timestamp_ms: 0,
            is_video: true,
        });
        // Add audio
        gop.frames.push(MediaFrame {
            data: vec![0xAF, 0x00],
            timestamp_ms: 0,
            is_video: false,
        });
        gop
    }

    #[test]
    fn test_ffmpeg_check() {
        let _ = is_ffmpeg_available();
    }

    #[test]
    fn test_empty_gops_error() {
        let result = export_to_file(
            vec![],
            None,
            None,
            Path::new("test.mp4"),
            MediaBackend::default(),
        );
        assert!(matches!(result, Err(StitcherError::NoData)));
    }
}
