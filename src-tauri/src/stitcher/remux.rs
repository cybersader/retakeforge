//! Remuxing Implementation
//!
//! Exports GOPs to a seamless output file through the selected media engine.

use super::clock::OutputClock;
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

    // Ensure output directory exists
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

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
    let parts: Vec<_> = (0..gops.len())
        .map(|i| (i, format!("Segment {}", i + 1)))
        .collect();
    let requested_chapters = write_chapters(&chapters_at(&gops, &parts), &metadata_path)?;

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
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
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
    let requested_chapters = write_chapters(chapters, &metadata_path)?;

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
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)?;
    }

    // Resolve each active take to its GOPs from the buffer
    let all_summaries = buffer.get_gop_summaries();
    let mut export_gops: Vec<Gop> = Vec::new();
    let mut parts: Vec<(usize, String)> = Vec::new();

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

        parts.push((export_gops.len(), label));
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
    let requested_chapters = write_chapters(&chapters_at(&export_gops, &parts), &metadata_path)?;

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

/// One chapter per part, each beginning at the first picture of its first GOP.
fn chapters_at(gops: &[Gop], parts: &[(usize, String)]) -> Vec<OutputChapter> {
    let clock = OutputClock::of(gops);
    parts
        .iter()
        .enumerate()
        .map(|(i, (first, title))| OutputChapter {
            start_ms: clock.file_ms(*first, 0),
            end_ms: match parts.get(i + 1) {
                Some((next, _)) => clock.file_ms(*next, 0),
                None => clock.end_ms(),
            },
            title: title.clone(),
        })
        .collect()
}

/// Write the FFMETADATA chapter file. DaVinci Resolve and other editors read these as timeline
/// markers. Returns the chapters as written.
fn write_chapters(
    chapters: &[OutputChapter],
    path: &Path,
) -> Result<Vec<OutputChapter>, StitcherError> {
    let mut content = String::from(";FFMETADATA1\n");
    let mut written = Vec::with_capacity(chapters.len());
    for c in chapters {
        let title = c.title.replace(['\n', '\r'], " ");
        // ffmetadata requires END > START; clamp degenerate chapters to 1ms.
        let end = c.end_ms.max(c.start_ms + 1);
        content.push_str(&format!(
            "\n[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={}\n",
            c.start_ms, end, title
        ));
        written.push(OutputChapter {
            start_ms: c.start_ms,
            end_ms: end,
            title,
        });
    }
    std::fs::write(path, &content)?;
    tracing::info!("Wrote {} chapters to {:?}", written.len(), path);
    Ok(written)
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

    // Close the gaps that rewinds, pauses and cuts leave. Footage that follows on keeps its
    // original packet times.
    let clock = OutputClock::of(gops);
    let mut normalized_frames: Vec<NormalizedFrame> = Vec::new();
    for (i, gop) in gops.iter().enumerate() {
        for frame in &gop.frames {
            normalized_frames.push(NormalizedFrame {
                data: &frame.data,
                normalized_ts: clock.packet_ms(i, frame.timestamp_ms),
                is_video: frame.is_video,
            });
        }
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
            "-y", // Overwrite output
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

    if !result.status.success() {
        let stderr = String::from_utf8_lossy(&result.stderr);
        tracing::error!("FFmpeg stderr: {}", stderr);
        return Err(StitcherError::FfmpegError(stderr.to_string()));
    }

    // Log FFmpeg output for debugging
    let stderr = String::from_utf8_lossy(&result.stderr);
    if !stderr.is_empty() {
        tracing::debug!("FFmpeg output: {}", stderr);
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::MediaFrame;
    use std::time::Duration;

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
