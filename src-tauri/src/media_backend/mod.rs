//! Shared desktop media selection. Callers supply the existing FFmpeg program path
//! so choosing the default preserves parameters, output, and cancellation behavior.
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::time::Instant;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MediaBackend {
    #[default]
    FfmpegCli,
    FfmpegBuiltin,
    Artcraft,
}

#[derive(Debug, Clone, Copy)]
enum MediaJob {
    Export,
    Thumbnail,
    TranscriptAudio,
}

const TARGET: &str = "retakeforge::media_backend";
const NOT_BUILT: &str = "Not included in this build";
const AUDIO_PROGRAM_ONLY: &str =
    "Transcript audio uses the FFmpeg program to preserve timing evidence";

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BackendStatus {
    pub id: MediaBackend,
    pub compiled_in: bool,
    pub available: bool,
    pub experimental: bool,
    pub reason: Option<&'static str>,
    pub transcript_audio: bool,
}

impl MediaBackend {
    const ALL: [Self; 3] = [Self::FfmpegCli, Self::FfmpegBuiltin, Self::Artcraft];

    fn compiled_in(self) -> bool {
        match self {
            Self::FfmpegCli => true,
            Self::FfmpegBuiltin => cfg!(feature = "media-libav"),
            Self::Artcraft => cfg!(feature = "media-craft"),
        }
    }

    fn unavailable(self) -> Option<&'static str> {
        if !self.compiled_in() {
            return Some(NOT_BUILT);
        }
        #[cfg(feature = "media-libav")]
        if self == Self::FfmpegBuiltin {
            return libav::unavailable();
        }
        None
    }

    fn unsupported(self, job: MediaJob) -> Option<&'static str> {
        self.unavailable().or_else(|| {
            (self != Self::FfmpegCli && matches!(job, MediaJob::TranscriptAudio))
                .then_some(AUDIO_PROGRAM_ONLY)
        })
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::FfmpegCli => "ffmpeg-cli",
            Self::FfmpegBuiltin => "ffmpeg-builtin",
            Self::Artcraft => "artcraft",
        }
    }
}

pub fn registry(ffmpeg_program_available: bool) -> Vec<BackendStatus> {
    MediaBackend::ALL
        .into_iter()
        .map(|id| {
            let compiled_in = id.compiled_in();
            let unavailable = id.unavailable().or_else(|| {
                (id == MediaBackend::FfmpegCli && !ffmpeg_program_available)
                    .then_some("FFmpeg was not found on PATH")
            });
            let available = unavailable.is_none();
            let reason = unavailable.or((id == MediaBackend::Artcraft).then_some("Experimental"));
            BackendStatus {
                id,
                compiled_in,
                available,
                experimental: id == MediaBackend::Artcraft,
                reason,
                transcript_audio: available && id.unsupported(MediaJob::TranscriptAudio).is_none(),
            }
        })
        .collect()
}

fn run<T, E>(
    backend: MediaBackend,
    job: MediaJob,
    work: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    let started = Instant::now();
    let result = work();
    tracing::debug!(target: TARGET, backend = backend.key(), ?job,
        elapsed_ms = started.elapsed().as_secs_f64() * 1000.0, success = result.is_ok(), "Media job finished");
    result
}

fn dispatch<T, E>(
    selected: MediaBackend,
    job: MediaJob,
    native: impl FnOnce(MediaBackend) -> anyhow::Result<T>,
    cli: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    if selected != MediaBackend::FfmpegCli {
        let reason = match selected.unsupported(job) {
            Some(reason) => reason.to_string(),
            None => match run(selected, job, || {
                // Native attempts only operate on private outputs. A Rust unwind must not
                // skip cleanup or the existing FFmpeg program fallback.
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| native(selected)))
                    .map_err(|_| anyhow::anyhow!("Native media engine panicked"))?
            }) {
                Ok(value) => return Ok(value),
                Err(error) => error.to_string(),
            },
        };
        tracing::warn!(target: TARGET, backend = selected.key(), ?job, %reason,
            fallback = MediaBackend::FfmpegCli.key(), "Falling back to the FFmpeg program");
    }
    run(MediaBackend::FfmpegCli, job, cli)
}

/// Transcript evidence v1 does not carry decoder/normalizer identity. Requests go
/// through this seam, but native decoders must not emit artifacts under that contract.
pub fn transcript_audio<T, E>(
    selected: MediaBackend,
    cli: impl FnOnce() -> Result<T, E>,
) -> Result<T, E> {
    dispatch(
        selected,
        MediaJob::TranscriptAudio,
        |_| anyhow::bail!(AUDIO_PROGRAM_ONLY),
        cli,
    )
}

#[cfg(feature = "media-craft")]
mod craft;
#[cfg(feature = "media-libav")]
mod libav;
#[cfg(any(feature = "media-craft", feature = "media-libav"))]
mod thumbnail;

/// Requested chapter times in the exported cut, in milliseconds.
pub struct OutputChapter {
    pub start_ms: u64,
    pub end_ms: u64,
    pub title: String,
}

// Serialize publishers even when two exports use different backends.
static EXPORT_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// FFmpeg's chapter text and the explicit app chapter boundaries describe the same cut.
pub fn export<E: From<anyhow::Error>>(
    selected: MediaBackend,
    input: &Path,
    metadata: &Path,
    chapters: &[OutputChapter],
    output: &Path,
    cli: impl FnOnce(&Path) -> Result<(), E>,
) -> Result<Option<&'static str>, E> {
    let _export = EXPORT_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    #[cfg(not(feature = "media-libav"))]
    let _ = metadata;
    #[cfg(not(feature = "media-craft"))]
    let _ = chapters;
    #[cfg(not(any(feature = "media-craft", feature = "media-libav")))]
    let _ = input;
    #[cfg(any(feature = "media-craft", feature = "media-libav"))]
    let is_mp4 = output
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"));
    #[cfg(any(feature = "media-craft", feature = "media-libav"))]
    let playback_check_failed = std::cell::Cell::new(false);
    let existed = writable_target(output)?.is_some();
    let (stage, warning) = dispatch(
        selected,
        MediaJob::Export,
        |backend| {
            #[cfg(any(feature = "media-craft", feature = "media-libav"))]
            {
                anyhow::ensure!(is_mp4, "The built-in exporter only supports MP4");
                let stage = StagedExport::new(output)?;
                match backend {
                    #[cfg(feature = "media-libav")]
                    MediaBackend::FfmpegBuiltin => libav::remux(input, metadata, &stage.path)?,
                    #[cfg(feature = "media-craft")]
                    MediaBackend::Artcraft => craft::remux(input, chapters, &stage.path)?,
                    _ => anyhow::bail!(NOT_BUILT),
                }
                checked(stage, |path| {
                    playback_check_failed.set(true);
                    validate_playback(path, "ffmpeg".as_ref())
                        .inspect(|_| playback_check_failed.set(false))
                })
            }
            #[cfg(not(any(feature = "media-craft", feature = "media-libav")))]
            {
                let _ = backend;
                anyhow::bail!(NOT_BUILT)
            }
        },
        || -> Result<_, E> {
            let stage = StagedExport::new(output)?;
            cli(&stage.path)?;
            #[cfg(any(feature = "media-craft", feature = "media-libav"))]
            if playback_check_failed.get() {
                // Stream copy can reproduce damage already rejected by the native playback check.
                // Everything else uses the same CLI path as an explicit program selection.
                return checked(stage, |path| {
                    let error = match validate_playback(path, "ffmpeg".as_ref()) {
                        Ok(true) => return Ok(true),
                        Ok(false) => anyhow::anyhow!("No playback verifier was available."),
                        Err(error) => error,
                    };
                    anyhow::bail!(
                        "Fallback MP4 was not saved. Switch Media backend to FFmpeg program to export without this check. {error}"
                    );
                }).map_err(E::from);
            }
            Ok((stage, None))
        },
    )?;
    // A failed rename is a destination problem. Never retry it with another encoder.
    stage.publish(output, existed)?;
    Ok(warning)
}

/// Per-export scratch is owner-only on Unix; TempDir's default follows the process umask.
/// Shared with the desktop binary's stitcher.
#[doc(hidden)]
pub fn export_scratch_dir(
    prefix: &str,
    parent: Option<&Path>,
) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    match parent {
        Some(path) => builder.tempdir_in(path),
        None => builder.tempdir(),
    }
}

#[cfg(any(feature = "media-craft", feature = "media-libav"))]
const UNVERIFIED_EXPORT: &str = "Playback unverified. Open the MP4 to check it.";

// Renaming over a read-only file can succeed on Unix when writing it would fail.
// Reject links and devices too, rather than replacing them with a video.
fn writable_target(output: &Path) -> anyhow::Result<Option<std::fs::Metadata>> {
    use std::io::ErrorKind;
    match std::fs::symlink_metadata(output) {
        Ok(info) => {
            if !info.is_file() || info.permissions().readonly() {
                return Err(std::io::Error::from(ErrorKind::PermissionDenied).into());
            }
            std::fs::OpenOptions::new().write(true).open(output)?;
            Ok(Some(info))
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

struct StagedExport {
    published: bool,
    path: std::path::PathBuf,
}

impl StagedExport {
    fn new(output: &Path) -> anyhow::Result<Self> {
        let parent = output
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = export_scratch_dir(".retakeforge-export-", Some(parent))?;
        let mut path = dir.path().join("output");
        if let Some(extension) = output.extension() {
            path.set_extension(extension);
        }
        // The private directory protects the stage. Create the file with normal output
        // permissions (0666 filtered by umask on Unix), not NamedTempFile's owner-only mode.
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)?;
        // Drop removes this file and only an empty directory, never other contents.
        let _ = dir.keep();
        Ok(Self {
            path,
            published: false,
        })
    }

    fn publish(mut self, output: &Path, existed: bool) -> anyhow::Result<()> {
        let file = std::fs::OpenOptions::new().write(true).open(&self.path)?;
        anyhow::ensure!(
            file.metadata()?.len() > 0,
            "The exporter wrote an empty file"
        );
        file.sync_all()?;
        drop(file);
        let target = writable_target(output)?;
        if existed && target.is_none() {
            return Err(std::io::Error::from(std::io::ErrorKind::NotFound).into());
        }
        anyhow::ensure!(
            existed || target.is_none(),
            "The destination appeared during export"
        );
        #[cfg(unix)]
        if let Some(existing) = target {
            std::fs::set_permissions(&self.path, existing.permissions())?;
        }
        // Same filesystem. Rust uses replace-existing semantics on Windows too.
        // Never unlink the old file first, including when Windows refuses a busy file.
        std::fs::rename(&self.path, output)?;
        self.published = true;
        Ok(())
    }
}

impl Drop for StagedExport {
    fn drop(&mut self) {
        if !self.published {
            let _ = std::fs::remove_file(&self.path);
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

#[cfg(any(feature = "media-craft", feature = "media-libav"))]
fn checked(
    stage: StagedExport,
    validate: impl FnOnce(&Path) -> anyhow::Result<bool>,
) -> anyhow::Result<(StagedExport, Option<&'static str>)> {
    let verified = validate(&stage.path)?;
    if !verified {
        tracing::warn!(target: TARGET, "No independent playback check was available");
    }
    Ok((stage, (!verified).then_some(UNVERIFIED_EXPORT)))
}

#[cfg(any(feature = "media-craft", feature = "media-libav"))]
fn validate_playback(path: &Path, program: &std::ffi::OsStr) -> anyhow::Result<bool> {
    use crate::host_command::host_command;
    use std::io::ErrorKind;
    // An executable without the expected decoders is not an independent validator.
    let decoder_list = match host_command(program)
        .args(["-hide_banner", "-decoders"])
        .output()
    {
        Ok(result) if result.status.success() => result.stdout,
        Ok(_) => return Ok(false),
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err.into()),
    };
    let decoder_list = String::from_utf8_lossy(&decoder_list);
    let has_decoder = |codec: &str| {
        decoder_list.lines().any(|line| {
            line.split_whitespace().nth(1) == Some(codec)
                || line.contains(&format!("(codec {codec})"))
        })
    };
    if !has_decoder("h264") || !has_decoder("aac") {
        return Ok(false);
    }
    let result = host_command(program)
        .args([
            "-nostdin",
            "-v",
            "error",
            "-xerror",
            "-err_detect",
            "explode",
            "-i",
        ])
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-map",
            "0:a:0?",
            "-abort_on",
            "empty_output+empty_output_stream",
            "-f",
            "null",
            "-",
        ])
        .output()?;
    anyhow::ensure!(
        result.status.success(),
        "Independent MP4 playback check failed: {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(true)
}

pub fn keyframe_thumbnail<E>(
    selected: MediaBackend,
    avc_header: &[u8],
    keyframe: &[u8],
    cli: impl FnOnce() -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, E> {
    #[cfg(not(any(feature = "media-craft", feature = "media-libav")))]
    let _ = (avc_header, keyframe);
    dispatch(
        selected,
        MediaJob::Thumbnail,
        |backend| {
            #[cfg(any(feature = "media-craft", feature = "media-libav"))]
            {
                let avcc = thumbnail::avc_payload(avc_header, 0)?;
                let sample = thumbnail::avc_payload(keyframe, 1)?;
                let picture = match backend {
                    #[cfg(feature = "media-libav")]
                    MediaBackend::FfmpegBuiltin => libav::thumbnail(avcc, sample)?,
                    #[cfg(feature = "media-craft")]
                    MediaBackend::Artcraft => craft::thumbnail(avcc, sample)?,
                    _ => anyhow::bail!(NOT_BUILT),
                };
                picture.jpeg()
            }
            #[cfg(not(any(feature = "media-craft", feature = "media-libav")))]
            {
                let _ = backend;
                anyhow::bail!(NOT_BUILT)
            }
        },
        cli,
    )
}

#[cfg(test)]
mod tests;
