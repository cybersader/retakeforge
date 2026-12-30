//! Remuxing Implementation
//!
//! Exports GOPs to a seamless output file through the selected media engine.

use super::clock::OutputClock;
use super::sound::{Item, SoundTrack};
use super::work::{self, WorkingFolder};
pub use crate::media_backend::OutputChapter;
use crate::media_backend::{self, stop::EXPORTS, MediaBackend};
use crate::video::Gop;
use std::borrow::Cow;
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

    /// Recorded footage was there when the export was planned and cannot be read now.
    #[error("Recorded footage cannot be read: {0}")]
    Footage(std::io::Error),

    #[error("Invalid output path")]
    InvalidPath,

    #[error(transparent)]
    Publication(#[from] anyhow::Error),
}

pub const UNREADABLE_FOOTAGE: &str =
    "The export stopped because some of the recorded footage cannot be read. No video was saved.";

/// The groups of an export, in order. A long one does not fit into memory, so the export asks for
/// one group at a time.
pub trait GroupReader {
    fn count(&self) -> usize;
    fn read(&mut self, index: usize) -> std::io::Result<Cow<'_, Gop>>;
}

impl GroupReader for Vec<Gop> {
    fn count(&self) -> usize {
        self.len()
    }

    fn read(&mut self, index: usize) -> std::io::Result<Cow<'_, Gop>> {
        Ok(Cow::Borrowed(&self[index]))
    }
}

impl StitcherError {
    /// Diagnostics (including FFmpeg's stderr) stay in the log, never in the action bar.
    pub fn user_message(&self) -> String {
        use std::io::ErrorKind;
        let kind = match self {
            Self::FfmpegNotFound => return self.to_string(),
            Self::Footage(_) => return UNREADABLE_FOOTAGE.to_owned(),
            // Direct I/O writes the intermediate FLV and chapter files. The
            // destination stage and rename go through Publication instead.
            Self::Io(error) => {
                return match error.kind() {
                    ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
                        "The drive with your recordings is full. Make room there and try again."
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
                if let Some(reason) = error.downcast_ref::<media_backend::DestinationExists>() {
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
                "Could not write to that folder. Choose another folder or check permissions."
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

    /// Concise system-level summary for logs without filesystem paths or chapter titles.
    pub fn log_summary(&self) -> String {
        match self {
            Self::NoData => "no_data".to_string(),
            Self::FfmpegNotFound => "ffmpeg_not_found".to_string(),
            Self::FfmpegError(stderr) => {
                crate::log_redact::sanitize_ffmpeg_error(stderr).to_string()
            }
            Self::Io(error) | Self::Footage(error) => match error.raw_os_error() {
                Some(code) => format!("kind={:?} os_error={code}", error.kind()),
                None => format!("kind={:?}", error.kind()),
            },
            Self::InvalidPath => "invalid_path".to_string(),
            Self::Publication(error) => {
                if error.is::<media_backend::PlaybackFailure>() {
                    "playback_check_failed".to_string()
                } else if error.is::<media_backend::DestinationAppeared>() {
                    "destination_appeared".to_string()
                } else if error.is::<media_backend::DestinationExists>() {
                    "destination_exists".to_string()
                } else if let Some(io) = error.downcast_ref::<std::io::Error>() {
                    match io.raw_os_error() {
                        Some(code) => format!("kind={:?} os_error={code}", io.kind()),
                        None => format!("kind={:?}", io.kind()),
                    }
                } else {
                    "publication_failed".to_string()
                }
            }
        }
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

/// Export GOPs to an output file with optional chapter markers. The intermediate file is as large as
/// the video and goes into `work_dir`, because the system's folder for temporary files is often kept
/// in memory.
pub fn export_to_file(
    mut gops: Vec<Gop>,
    clock: &OutputClock,
    avc_sequence_header: Option<Vec<u8>>,
    aac_sequence_header: Option<Vec<u8>>,
    output_path: &Path,
    backend: MediaBackend,
    work_dir: &Path,
) -> Result<ExportedFile, StitcherError> {
    if gops.is_empty() {
        return Err(StitcherError::NoData);
    }
    if backend == MediaBackend::FfmpegCli && !is_ffmpeg_available() {
        return Err(StitcherError::FfmpegNotFound);
    }

    let output_path = output_path.to_path_buf();

    // Create temp directory for intermediate file
    // Outlives the files, so that quitting waits until they are removed.
    let _running = EXPORTS.begin();
    let folder = WorkingFolder::new(work_dir)?;

    // Count total frames
    let total_frames: usize = gops.iter().map(|g| g.frames.len()).sum();
    tracing::info!(
        "Exporting {} GOPs ({} frames) to {}",
        gops.len(),
        total_frames,
        crate::log_redact::path_hint(&output_path)
    );

    // Write all frames to a single FLV file
    let flv_path = folder.join(work::FLV);
    write_combined_flv(
        &mut gops,
        clock,
        avc_sequence_header,
        aac_sequence_header,
        &flv_path,
    )?;

    let flv_size = std::fs::metadata(&flv_path)?.len();
    tracing::info!("Wrote combined FLV: {} bytes", flv_size);

    // Generate chapter metadata file for GOP boundaries
    let metadata_path = folder.join(work::CHAPTERS);
    let parts: Vec<_> = (0..gops.len())
        .map(|i| (i, format!("Segment {}", i + 1)))
        .collect();
    let requested_chapters = write_chapters(&chapters_at(clock, &parts), &metadata_path)?;

    // Remux FLV to the output with chapters.
    let warning = media_backend::export(
        backend,
        &flv_path,
        &metadata_path,
        &requested_chapters,
        &output_path,
        |destination| run_ffmpeg_remux(&flv_path, &metadata_path, destination),
    )?;

    tracing::info!(
        "Export complete: {}",
        crate::log_redact::path_hint(&output_path)
    );
    Ok(ExportedFile {
        path: output_path,
        warning,
    })
}

/// Export a GOP sequence with explicit chapters for `export_project`:
/// the caller walks the derived EDL (all shipping takes in order) and resolves each take's
/// buffer range to GOPs; chapters come from the EDL (segment starts and promoted markers)
/// in output time rather than per-GOP numbering. `clock` is the one the chapters were taken from.
pub fn export_gops_with_chapters<R: GroupReader + ?Sized>(
    groups: &mut R,
    clock: &OutputClock,
    avc_sequence_header: Option<Vec<u8>>,
    aac_sequence_header: Option<Vec<u8>>,
    chapters: &[OutputChapter],
    output_path: &Path,
    backend: MediaBackend,
    work_dir: &Path,
) -> Result<ExportedFile, StitcherError> {
    export_gops_with_chapters_and_overwrite(
        groups,
        clock,
        avc_sequence_header,
        aac_sequence_header,
        chapters,
        output_path,
        backend,
        work_dir,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn export_gops_with_chapters_and_overwrite<R: GroupReader + ?Sized>(
    groups: &mut R,
    clock: &OutputClock,
    avc_sequence_header: Option<Vec<u8>>,
    aac_sequence_header: Option<Vec<u8>>,
    chapters: &[OutputChapter],
    output_path: &Path,
    backend: MediaBackend,
    work_dir: &Path,
    allow_overwrite: bool,
) -> Result<ExportedFile, StitcherError> {
    if groups.count() == 0 {
        return Err(StitcherError::NoData);
    }
    if backend == MediaBackend::FfmpegCli && !is_ffmpeg_available() {
        return Err(StitcherError::FfmpegNotFound);
    }

    let output_path = output_path.to_path_buf();
    // Outlives the files, so that quitting waits until they are removed.
    let _running = EXPORTS.begin();
    let folder = WorkingFolder::new(work_dir)?;

    tracing::info!(
        "Exporting project cut: {} GOPs, {} chapters -> {}",
        groups.count(),
        chapters.len(),
        crate::log_redact::path_hint(&output_path)
    );

    let flv_path = folder.join(work::FLV);
    write_combined_flv(
        groups,
        clock,
        avc_sequence_header,
        aac_sequence_header,
        &flv_path,
    )?;

    let metadata_path = folder.join(work::CHAPTERS);
    let requested_chapters = write_chapters(chapters, &metadata_path)?;

    let warning = media_backend::export_with_overwrite(
        backend,
        &flv_path,
        &metadata_path,
        &requested_chapters,
        &output_path,
        allow_overwrite,
        |destination| run_ffmpeg_remux(&flv_path, &metadata_path, destination),
    )?;
    tracing::info!(
        "Project export complete: {}",
        crate::log_redact::path_hint(&output_path)
    );
    Ok(ExportedFile {
        path: output_path,
        warning,
    })
}

/// One chapter per part, each beginning at the first picture of its first GOP.
fn chapters_at(clock: &OutputClock, parts: &[(usize, String)]) -> Vec<OutputChapter> {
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

/// The longest title that the chapter table of an MP4 can hold.
const MAX_TITLE_BYTES: usize = 255;

/// Chapters that every exporter accepts: in order, one per moment, with a plain title. If several
/// begin at the same time, the first one in the list stays, which is the name of the Segment.
fn clean_chapters(chapters: &[OutputChapter]) -> Vec<OutputChapter> {
    let mut sorted: Vec<&OutputChapter> = chapters.iter().collect();
    sorted.sort_by_key(|c| c.start_ms);
    let mut clean: Vec<OutputChapter> = Vec::with_capacity(sorted.len());
    for c in sorted {
        let mut title: String = c
            .title
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect();
        let fits = (0..=MAX_TITLE_BYTES.min(title.len()))
            .rev()
            .find(|at| title.is_char_boundary(*at));
        title.truncate(fits.unwrap_or(0));
        let mut title = title.trim().to_string();
        if title.is_empty() {
            title = format!("Chapter {}", clean.len() + 1);
        }
        if let Some(last) = clean.last_mut() {
            if last.start_ms == c.start_ms {
                tracing::warn!(
                    "Chapter at {} ms is left out: another one begins at the same time",
                    c.start_ms
                );
                last.end_ms = last.end_ms.max(c.end_ms);
                continue;
            }
            last.end_ms = c.start_ms;
        }
        clean.push(OutputChapter {
            start_ms: c.start_ms,
            end_ms: c.end_ms.max(c.start_ms + 1),
            title,
        });
    }
    clean
}

/// Write the FFMETADATA chapter file. DaVinci Resolve and other editors read these as timeline
/// markers. Returns the chapters as written.
fn write_chapters(
    chapters: &[OutputChapter],
    path: &Path,
) -> Result<Vec<OutputChapter>, StitcherError> {
    let chapters = clean_chapters(chapters);
    let mut content = String::from(";FFMETADATA1\n");
    for c in &chapters {
        let mut title = String::new();
        for letter in c.title.chars() {
            if matches!(letter, '=' | ';' | '#' | '\\') {
                title.push('\\');
            }
            title.push(letter);
        }
        content.push_str(&format!(
            "\n[CHAPTER]\nTIMEBASE=1/1000\nSTART={}\nEND={}\ntitle={}\n",
            c.start_ms, c.end_ms, title
        ));
    }
    std::fs::write(path, &content)?;
    tracing::info!("Wrote {} chapters to metadata file", chapters.len());
    Ok(chapters)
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
struct NormalizedFrame {
    data: Vec<u8>,
    normalized_ts: u32,
    is_video: bool,
}

/// Write all GOPs to a single FLV file with CONTINUOUS timestamps
/// This fixes the issue where rewinding creates timestamp gaps
///
/// Only one group is in memory, and the packets of it that belong behind the start of a later one.
#[doc(hidden)]
pub fn write_combined_flv<R: GroupReader + ?Sized>(
    groups: &mut R,
    clock: &OutputClock,
    avc_sequence_header: Option<Vec<u8>>,
    aac_sequence_header: Option<Vec<u8>>,
    path: &Path,
) -> Result<(), StitcherError> {
    let mut file = std::io::BufWriter::with_capacity(1 << 18, std::fs::File::create(path)?);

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

    // Everything up to the earliest packet of all later groups is complete and can be written.
    let mut complete_until = vec![u32::MAX; clock.len()];
    for i in (1..clock.len()).rev() {
        complete_until[i - 1] = complete_until[i].min(clock.earliest_ms(i));
    }

    // Close the gaps that rewinds, pauses and cuts leave. Footage that follows on keeps its
    // original packet times.
    let mut sound = SoundTrack::new(aac_sequence_header.as_deref());
    let mut waiting: Vec<NormalizedFrame> = Vec::new();
    let (mut video_count, mut audio_count, mut final_duration) = (0usize, 0usize, 0u32);
    for (i, until) in complete_until.into_iter().enumerate() {
        EXPORTS.check()?;
        let gop = groups.read(i).map_err(StitcherError::Footage)?;
        let items = sound.group(clock, i, &gop.frames);
        let mut frames = gop.into_owned().frames;
        waiting.extend(items.into_iter().map(|(normalized_ts, item)| {
            let (data, is_video) = match item {
                Item::Frame(n) => (std::mem::take(&mut frames[n].data), frames[n].is_video),
                Item::Silence => (sound.silence().to_vec(), false),
            };
            NormalizedFrame {
                data,
                normalized_ts,
                is_video,
            }
        }));
        // Packets with the same time stay in the order of their groups.
        waiting.sort_by_key(|f| f.normalized_ts);
        // The sound of a later group can stand a little before its own time.
        let until = match until {
            u32::MAX => until,
            until => until.saturating_sub(sound.margin_ms()),
        };
        let complete = waiting.partition_point(|f| f.normalized_ts <= until);
        for frame in waiting.drain(..complete) {
            let tag_type = if frame.is_video {
                video_count += 1;
                0x09
            } else {
                audio_count += 1;
                0x08
            };
            final_duration = frame.normalized_ts;
            write_flv_tag(&mut file, tag_type, &frame.data, frame.normalized_ts)?;
        }
    }
    file.flush()?;
    tracing::info!(
        left_out = sound.left_out,
        silent = sound.silent,
        "Sound packets at the joins"
    );

    tracing::info!(
        "Output: {} video + {} audio = {} frames, continuous timestamps 0ms-{}ms ({:.2}s)",
        video_count,
        audio_count,
        video_count + audio_count,
        final_duration,
        final_duration as f32 / 1000.0
    );
    Ok(())
}

/// Write an FLV tag
fn write_flv_tag(
    file: &mut impl Write,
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
        "Running FFmpeg remux: {} -> {} (with chapters)",
        crate::log_redact::path_hint(input),
        crate::log_redact::path_hint(output)
    );

    let result = EXPORTS
        .output(crate::host_command::host_command("ffmpeg").args([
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
        ]))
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
        tracing::error!(
            command = "ffmpeg_remux",
            exit_code = result.status.code(),
            error = crate::log_redact::sanitize_ffmpeg_error(&stderr),
            "Video remux not completed"
        );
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
            .contains("another folder or check permissions"));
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
            assert!(message.contains("drive with your recordings is full"));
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
            &OutputClock::new(&[], &[]),
            None,
            None,
            Path::new("test.mp4"),
            MediaBackend::default(),
            Path::new("unused"),
        );
        assert!(matches!(result, Err(StitcherError::NoData)));
    }

    #[test]
    fn chapters_are_plain_ordered_and_one_per_moment() {
        let chapter = |start_ms, end_ms, title: &str| OutputChapter {
            start_ms,
            end_ms,
            title: title.into(),
        };
        let long = "\u{e4}".repeat(200);
        let clean = clean_chapters(&[
            chapter(0, 1, " Intro\n"),
            chapter(0, 5_000, "mark on the first picture"),
            chapter(9_000, 12_000, &long),
            chapter(5_000, 9_000, " \t"),
        ]);
        let shown: Vec<_> = clean
            .iter()
            .map(|c| (c.start_ms, c.end_ms, c.title.as_str()))
            .collect();
        assert_eq!(
            shown,
            [
                (0, 5_000, "Intro"),
                (5_000, 9_000, "Chapter 2"),
                (9_000, 12_000, &long[..254]),
            ]
        );
    }

    /// The order in which all packets were written when they were sorted in memory at once.
    #[test]
    fn one_group_at_a_time_writes_the_same_file() {
        use crate::buffer::SourceId;
        use crate::stitcher::{GopOrigin, RecordedIn};
        // Late sound reaches into the next two groups, several packets share a time, and the sound
        // of the fifth group begins before the silent ones in front of it.
        let mut gops = Vec::new();
        for n in 0..8u32 {
            let start = n * 100;
            let mut gop = Gop::new(
                Duration::from_millis(u64::from(start)),
                Duration::from_millis(u64::from(start)),
                Duration::from_millis(100),
            );
            let mut push = |at: u32, is_video: bool| {
                let kind = if is_video { 0x27 } else { 0xAF };
                let count = gop.frames.len() as u8;
                gop.frames.push(MediaFrame {
                    data: vec![kind, 1, 0, 0, 0, n as u8, count],
                    timestamp_ms: at,
                    is_video,
                });
            };
            for at in [0, 33, 66] {
                push(start + at, true);
            }
            match n {
                0 | 1 => [50, 100, 133, 200, 233]
                    .map(|at| push(start + at, false))
                    .len(),
                4 => [-150i64, -90, 0]
                    .map(|at| push((i64::from(start) + at) as u32, false))
                    .len(),
                _ => 0,
            };
            gops.push(gop);
        }
        let header = Some(vec![0xAF, 0, 0x11, 0x90]);
        for (joined, header) in [
            (false, None),
            (true, None),
            (false, header.clone()),
            (true, header),
        ] {
            let origins: Vec<_> = (0..gops.len())
                .map(|n| GopOrigin {
                    take: if joined { n } else { 0 },
                    source: RecordedIn::Session(SourceId::from_u128(1).unwrap()),
                    seq: n as u64,
                })
                .collect();
            let clock = OutputClock::new(&gops, &origins);
            let mut sound = SoundTrack::new(header.as_deref());
            let mut all: Vec<(u32, bool, Vec<u8>)> = Vec::new();
            for (i, gop) in gops.iter().enumerate() {
                for (at, item) in sound.group(&clock, i, &gop.frames) {
                    all.push(match item {
                        Item::Frame(n) => (at, gop.frames[n].is_video, gop.frames[n].data.clone()),
                        Item::Silence => (at, false, sound.silence().to_vec()),
                    });
                }
            }
            all.sort_by_key(|(at, ..)| *at);
            let mut expected = b"FLV\x01\x05\0\0\0\x09\0\0\0\0".to_vec();
            if let Some(header) = &header {
                write_flv_tag(&mut expected, 8, header, 0).unwrap();
            }
            for (at, is_video, data) in all {
                write_flv_tag(&mut expected, if is_video { 9 } else { 8 }, &data, at).unwrap();
            }
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("one.flv");
            write_combined_flv(&mut gops, &clock, None, header, &path).unwrap();
            assert!(std::fs::read(&path).unwrap() == expected, "joined {joined}");
        }
    }
}
