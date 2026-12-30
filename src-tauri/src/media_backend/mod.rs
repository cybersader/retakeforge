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
pub mod stop;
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
    export_with_overwrite(selected, input, metadata, chapters, output, true, cli)
}

/// Export to `output`, refusing to replace an existing file when `allow_overwrite` is false
/// (used when the app adjusted the Save dialog's path, so the dialog never asked about replacing
/// the adjusted name).
pub fn export_with_overwrite<E: From<anyhow::Error>>(
    selected: MediaBackend,
    input: &Path,
    metadata: &Path,
    chapters: &[OutputChapter],
    output: &Path,
    allow_overwrite: bool,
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
    if !allow_overwrite {
        match std::fs::symlink_metadata(output) {
            Ok(_) => {
                let name = output
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("That file")
                    .to_owned();
                return Err(anyhow::Error::new(DestinationExists(name)).into());
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(anyhow::Error::from(error).into()),
        }
    }
    // Resolve a selected link once. Keep the requested format even if the real
    // file has another extension, but stage on the real file's filesystem.
    let destination = resolve_destination(output).map_err(anyhow::Error::from)?;
    let stage_name = destination.with_file_name(output.file_name().unwrap_or_default());
    let original = if allow_overwrite {
        writable_target(&destination)?
    } else {
        None
    };
    let (stage, warning) = dispatch(
        selected,
        MediaJob::Export,
        |backend| {
            #[cfg(any(feature = "media-craft", feature = "media-libav"))]
            {
                anyhow::ensure!(is_mp4, "The built-in exporter only supports MP4");
                let stage = StagedExport::new(&stage_name)?;
                match backend {
                    #[cfg(feature = "media-libav")]
                    MediaBackend::FfmpegBuiltin => libav::remux(input, metadata, &stage.path)?,
                    #[cfg(feature = "media-craft")]
                    MediaBackend::Artcraft => craft::remux(input, chapters, &stage.path)
                        .inspect_err(|error| {
                            // FFmpeg copies such footage without a word, so its file is checked too.
                            if error.is::<craft::MixedSettings>() {
                                playback_check_failed.set(true);
                            }
                        })?,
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
            let stage = StagedExport::new(&stage_name)?;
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
                    anyhow::bail!(PlaybackFailure(error));
                })
                .map_err(E::from);
            }
            Ok((stage, None))
        },
    )?;
    // A failed rename is a destination problem. Never retry it with another encoder.
    stage.publish(&destination, original)?;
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

pub(crate) const PLAYBACK_FAILURE: &str = "Fallback MP4 was not saved. Switch Media backend to FFmpeg program to export without this check.";

#[derive(Debug, thiserror::Error)]
#[error("{PLAYBACK_FAILURE} {0}")]
pub(crate) struct PlaybackFailure(anyhow::Error);

#[derive(Debug, thiserror::Error)]
#[error("The destination appeared during export. Choose another name or folder.")]
pub(crate) struct DestinationAppeared;

#[derive(Debug, thiserror::Error)]
#[error("{0} already exists. Choose another name.")]
pub(crate) struct DestinationExists(String);

fn resolve_destination(output: &Path) -> std::io::Result<std::path::PathBuf> {
    match std::fs::symlink_metadata(output) {
        Ok(info) if info.is_symlink() => output.canonicalize(),
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(output.to_owned()),
    }
}

// Keep the original inode alive on Unix. Windows can defer deletion until the
// last handle closes, so remember the file ID without retaining that handle.
#[cfg(unix)]
struct Target(std::fs::File);
#[cfg(windows)]
#[derive(PartialEq)]
struct Target(u32, u32, u32);

#[cfg(windows)]
fn identify(file: std::fs::File) -> std::io::Result<Target> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
    };
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the file owns a live handle and info is writable for this call.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(Target(
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

// Directory write access alone can allow replacing a read-only file on Unix.
fn writable_target(output: &Path) -> anyhow::Result<Option<Target>> {
    use std::io::ErrorKind;
    match std::fs::symlink_metadata(output) {
        Ok(info) => {
            if !info.is_file() || info.permissions().readonly() {
                return Err(std::io::Error::from(ErrorKind::PermissionDenied).into());
            }
            let file = std::fs::OpenOptions::new().write(true).open(output)?;
            #[cfg(unix)]
            let target = Target(file);
            #[cfg(windows)]
            let target = identify(file)?;
            Ok(Some(target))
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

    fn publish(mut self, output: &Path, original: Option<Target>) -> anyhow::Result<()> {
        let file = std::fs::OpenOptions::new().write(true).open(&self.path)?;
        anyhow::ensure!(
            file.metadata()?.len() > 0,
            "The exporter wrote an empty file"
        );
        file.sync_all()?;
        drop(file);
        let current = if original.is_some() {
            writable_target(output)?
        } else {
            None
        };
        if let Some((original, current)) = original.zip(current) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let old = original.0.metadata()?;
                let now = current.0.metadata()?;
                anyhow::ensure!(
                    old.dev() == now.dev() && old.ino() == now.ino(),
                    DestinationAppeared
                );
                if let Err(error) = std::fs::set_permissions(&self.path, now.permissions()) {
                    tracing::warn!(target: TARGET, %error, "Could not copy export permissions");
                }
            }
            #[cfg(windows)]
            anyhow::ensure!(original == current, DestinationAppeared);
            // Never unlink the existing video first, even on Windows.
            std::fs::rename(&self.path, output)?;
        } else {
            // Keep cleanup with StagedExport, including when the first move fails.
            let mut stage = tempfile::TempPath::from_path(&self.path);
            stage.disable_cleanup(true);
            if let Err(failure) = stage.persist_noclobber(output) {
                retry_new_name(&self.path, output, failure.error)?;
            }
        }
        self.published = true;
        Ok(())
    }
}

// Some volumes support ordinary rename but neither an exclusive rename nor
// tempfile's hard-link fallback. Never retry a collision or a normal I/O failure.
fn retry_new_name(stage: &Path, output: &Path, error: std::io::Error) -> anyhow::Result<()> {
    use std::io::ErrorKind;
    if error.kind() == ErrorKind::AlreadyExists {
        anyhow::bail!(DestinationAppeared);
    }
    #[cfg(unix)]
    let unsupported = error.raw_os_error().is_some_and(|code| {
        // macOS distinguishes ENOTSUP from EOPNOTSUPP; Linux aliases them.
        [
            libc::EINVAL,
            libc::ENOTSUP,
            libc::EOPNOTSUPP,
            libc::EPERM,
            libc::ENOSYS,
        ]
        .contains(&code)
    });
    #[cfg(windows)]
    let unsupported = {
        use windows_sys::Win32::Foundation::{
            ERROR_CALL_NOT_IMPLEMENTED, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
            ERROR_NOT_SUPPORTED,
        };
        matches!(
            error.raw_os_error().map(|code| code as u32),
            Some(
                ERROR_CALL_NOT_IMPLEMENTED
                    | ERROR_INVALID_FUNCTION
                    | ERROR_INVALID_PARAMETER
                    | ERROR_NOT_SUPPORTED
            )
        )
    };
    if !unsupported && error.kind() != ErrorKind::Unsupported {
        return Err(error.into());
    }
    // This fallback cannot be atomic against a new arrival. Check immediately
    // before renaming and count even a dangling link as an occupied name.
    match std::fs::symlink_metadata(output) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(std::fs::rename(stage, output)?),
        Err(e) => Err(e.into()),
        Ok(_) => anyhow::bail!(DestinationAppeared),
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
    let result = stop::EXPORTS.output(
        host_command(program)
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
            ]),
    )?;
    anyhow::ensure!(
        result.status.success(),
        "Independent MP4 playback check failed: {}",
        String::from_utf8_lossy(&result.stderr).trim()
    );
    Ok(true)
}

#[cfg(any(feature = "media-craft", feature = "media-libav"))]
fn decode_native_thumbnail(
    backend: MediaBackend,
    avc_header: &[u8],
    keyframe: &[u8],
) -> anyhow::Result<Vec<u8>> {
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

pub fn keyframe_thumbnail<E>(
    selected: MediaBackend,
    avc_header: &[u8],
    keyframe: &[u8],
    cli: impl FnOnce() -> Result<Vec<u8>, E>,
) -> Result<Vec<u8>, E> {
    #[cfg(not(any(feature = "media-craft", feature = "media-libav")))]
    let _ = (avc_header, keyframe);
    let result = dispatch(
        selected,
        MediaJob::Thumbnail,
        |backend| {
            #[cfg(any(feature = "media-craft", feature = "media-libav"))]
            {
                decode_native_thumbnail(backend, avc_header, keyframe)
            }
            #[cfg(not(any(feature = "media-craft", feature = "media-libav")))]
            {
                let _ = backend;
                anyhow::bail!(NOT_BUILT)
            }
        },
        cli,
    );
    #[cfg(feature = "media-craft")]
    if result.is_err() && selected == MediaBackend::FfmpegCli {
        if let Ok(Ok(jpeg)) = run(MediaBackend::Artcraft, MediaJob::Thumbnail, || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                decode_native_thumbnail(MediaBackend::Artcraft, avc_header, keyframe)
            }))
        }) {
            return Ok(jpeg);
        }
    }
    result
}

#[cfg(test)]
mod tests;
