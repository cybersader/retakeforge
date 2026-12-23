//! Model-free transcription engine seam and supervised JSONL process adapter.

use super::artifact::{
    EvidenceRunId, NormalizedAudioRevision, TranscriptEngineProvenance, TranscriptPolicyIdentity,
};
use super::extraction::{
    CancelToken, ExtractedAudio, ExtractionError, ExtractionStage, TranscriptionSessionLease,
};
use super::model_import::VerifiedModelInstallation;
use super::process::{sleep_poll, ProcessError, SupervisedChild};
use super::protocol::{
    decode_line, encode_line, validate_infer, validate_progress, validate_ready, validate_result,
    CanonicalU64, ChunkPolicy, ModelIdentity, PcmIdentity, ProtocolError, ProtocolMessage,
    ProtocolSeam, ResultStatus, ADAPTER_VERSION, CHANNELS, CHUNK_POLICY_ID, CHUNK_POLICY_VERSION,
    CONTROL_FRAME_MAX_BYTES, MODEL_ARTIFACT, MODEL_BYTES, MODEL_ID, MODEL_SHA256, PROTOCOL_VERSION,
    SAMPLE_FORMAT, SAMPLE_RATE_HZ, WORD_GROUPING_VERSION,
};
use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use thiserror::Error;

const READY_TIMEOUT: Duration = Duration::from_secs(5);
const WRITE_TIMEOUT: Duration = Duration::from_millis(100);
const CANCEL_WRITE_TIMEOUT: Duration = Duration::from_millis(10);
const CLEANUP_TIMEOUT: Duration = Duration::from_secs(1);
const DEFAULT_JOB_TIMEOUT: Duration = Duration::from_secs(30 * 60);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EngineProgress {
    pub completed_owned_samples: u64,
    pub total_samples: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EngineWord {
    pub start_sample: u64,
    pub end_sample: u64,
    pub text: String,
    pub confidence: Option<f32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineChunkPolicyIdentity {
    pub id: String,
    pub version: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct EngineOutput {
    pub words: Vec<EngineWord>,
    pub seams: Vec<ProtocolSeam>,
    pub runtime_name: String,
    pub runtime_version: String,
    pub runtime_revision: String,
    pub adapter_version: u32,
    pub word_grouping_version: u32,
    pub chunk_policy: EngineChunkPolicyIdentity,
    pub confidence_method: String,
}

impl EngineOutput {
    /// Copy the identity actually bound by the validated Ready/Infer exchange into a future artifact
    /// producer. Caller-owned semantic fields such as `engine_id` and `word_time_unit_ms` remain
    /// untouched. Current engine evidence never authorizes precision.
    pub fn apply_provenance_to(&self, provenance: &mut TranscriptEngineProvenance) {
        provenance.adapter_version = self.adapter_version;
        provenance.runtime_name = self.runtime_name.clone();
        provenance.runtime_version = self.runtime_version.clone();
        provenance.runtime_revision = self.runtime_revision.clone();
        provenance.word_grouping_version = self.word_grouping_version;
        provenance.chunk_policy = Some(TranscriptPolicyIdentity {
            id: self.chunk_policy.id.clone(),
            version: self.chunk_policy.version,
        });
        provenance.confidence_method = self.confidence_method.clone();
        provenance.precision_qualification = None;
        provenance.precision_edits_authorized = false;
    }
}

/// Borrowed engine input. `from_extracted` ensures the extraction `TempArtifact` owner remains live
/// for the complete synchronous call; only a borrowed path reaches the process adapter.
pub struct EngineRequest<'a> {
    pub run_id: &'a EvidenceRunId,
    pub pcm_path: &'a Path,
    pub normalized_audio: &'a NormalizedAudioRevision,
    pub model: &'a VerifiedModelInstallation,
    pub timeout: Duration,
}

impl<'a> EngineRequest<'a> {
    pub fn from_extracted(
        run_id: &'a EvidenceRunId,
        audio: &'a ExtractedAudio,
        model: &'a VerifiedModelInstallation,
    ) -> Self {
        Self {
            run_id,
            pcm_path: audio.pcm.path(),
            normalized_audio: &audio.revision,
            model,
            timeout: DEFAULT_JOB_TIMEOUT,
        }
    }
}

pub trait TranscriptionEngine: Send + Sync {
    fn transcribe(
        &self,
        request: EngineRequest<'_>,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(EngineProgress),
    ) -> Result<EngineOutput, EngineError>;
}

#[derive(Debug, Error)]
pub enum EngineError {
    #[error("native transcription support was not built")]
    NotBuilt,
    #[error("native transcription is unsupported on this runtime")]
    UnsupportedRuntime,
    #[error("the verified model is missing or unreadable")]
    ModelMissing,
    #[error("the model does not match the pinned identity: {0}")]
    InvalidModel(String),
    #[error("sidecar protocol failure: {0}")]
    InvalidProtocol(#[from] ProtocolError),
    #[error("sidecar process failed: {0}")]
    ChildCrash(String),
    #[error("transcription was cancelled")]
    Cancelled,
    #[error("transcription exceeded its deadline")]
    Timeout,
    #[error("native transcription resource limit was exceeded: {0}")]
    ResourceLimit(String),
    #[error("PCM evidence is invalid: {0}")]
    InvalidPcm(String),
    #[error("sidecar process I/O failed: {0}")]
    Process(#[from] ProcessError),
}

#[derive(Debug, Error)]
pub enum SessionEngineError {
    #[error(transparent)]
    Session(#[from] ExtractionError),
    #[error(transparent)]
    Engine(#[from] EngineError),
}

/// The sole extraction-to-inference handoff helper. It validates the retained lease immediately
/// before native work, uses its registered cancellation token, and validates again before returning
/// evidence.
pub fn transcribe_with_session(
    lease: &TranscriptionSessionLease<'_>,
    engine: &dyn TranscriptionEngine,
    request: EngineRequest<'_>,
    progress: &mut dyn FnMut(EngineProgress),
) -> Result<EngineOutput, SessionEngineError> {
    lease.validate(ExtractionStage::Inference)?;
    let output = engine.transcribe(request, lease.cancel_token(), progress)?;
    lease.validate(ExtractionStage::Inference)?;
    Ok(output)
}

pub struct NotBuiltEngine;

impl TranscriptionEngine for NotBuiltEngine {
    fn transcribe(
        &self,
        _request: EngineRequest<'_>,
        _cancel: &CancelToken,
        _progress: &mut dyn FnMut(EngineProgress),
    ) -> Result<EngineOutput, EngineError> {
        Err(EngineError::NotBuilt)
    }
}

#[derive(Clone, Debug)]
pub struct SidecarEngine {
    executable: PathBuf,
}

impl SidecarEngine {
    pub fn new(executable: PathBuf) -> Self {
        Self { executable }
    }
}

impl TranscriptionEngine for SidecarEngine {
    fn transcribe(
        &self,
        request: EngineRequest<'_>,
        cancel: &CancelToken,
        progress: &mut dyn FnMut(EngineProgress),
    ) -> Result<EngineOutput, EngineError> {
        #[cfg(not(feature = "native-transcription"))]
        {
            let _ = (request, cancel, progress);
            return Err(EngineError::NotBuilt);
        }

        #[cfg(all(
            feature = "native-transcription",
            not(all(target_os = "linux", target_arch = "x86_64"))
        ))]
        {
            let _ = (request, cancel, progress);
            return Err(EngineError::UnsupportedRuntime);
        }

        #[cfg(all(
            feature = "native-transcription",
            target_os = "linux",
            target_arch = "x86_64"
        ))]
        run_sidecar(&self.executable, request, cancel, progress)
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn run_sidecar(
    executable: &Path,
    request: EngineRequest<'_>,
    cancel: &CancelToken,
    progress_callback: &mut dyn FnMut(EngineProgress),
) -> Result<EngineOutput, EngineError> {
    validate_engine_request(&request)?;
    if cancel.is_cancelled() {
        return Err(EngineError::Cancelled);
    }

    let model_file =
        open_regular_nofollow(request.model.model_path()).map_err(|_| EngineError::ModelMissing)?;
    let pcm_file = open_regular_nofollow(request.pcm_path)
        .map_err(|error| EngineError::InvalidPcm(error.to_string()))?;
    let pcm_bytes = request
        .normalized_audio
        .sample_count
        .checked_mul(2)
        .ok_or_else(|| EngineError::InvalidPcm("sample byte count overflow".into()))?;
    if pcm_file
        .metadata()
        .map_err(|error| EngineError::InvalidPcm(error.to_string()))?
        .len()
        != pcm_bytes
    {
        return Err(EngineError::InvalidPcm(
            "PCM file length differs from immutable sample count".into(),
        ));
    }

    let inherited_model = duplicate_inheritable(&model_file)?;
    let inherited_pcm = duplicate_inheritable(&pcm_file)?;
    let model_fd = inherited_model.as_raw_fd_u32()?;
    let pcm_fd = inherited_pcm.as_raw_fd_u32()?;
    if model_fd == pcm_fd {
        return Err(EngineError::InvalidProtocol(ProtocolError::PcmIdentity(
            "inherited descriptors alias".into(),
        )));
    }

    let infer = ProtocolMessage::Infer {
        protocol_version: PROTOCOL_VERSION,
        run_id: request.run_id.0.clone(),
        model: ModelIdentity {
            inherited_fd: model_fd,
            model_id: MODEL_ID.into(),
            artifact_name: MODEL_ARTIFACT.into(),
            byte_length: CanonicalU64(MODEL_BYTES),
            sha256: MODEL_SHA256.into(),
        },
        pcm: PcmIdentity {
            inherited_fd: pcm_fd,
            sample_count: CanonicalU64(request.normalized_audio.sample_count),
            sample_rate_hz: request.normalized_audio.sample_rate_hz,
            channels: request.normalized_audio.channels,
            sample_format: request.normalized_audio.sample_format.clone(),
            sha256: request.normalized_audio.pcm_sha256.clone(),
        },
        chunk_policy: ChunkPolicy::current(),
    };
    validate_infer(&infer)?;
    let infer_line = encode_line(&infer)?;
    if infer_line.len() > CONTROL_FRAME_MAX_BYTES + 1 {
        return Err(EngineError::InvalidProtocol(ProtocolError::FrameTooLarge {
            limit: CONTROL_FRAME_MAX_BYTES,
        }));
    }

    let args = Vec::<String>::new();
    let mut child = SupervisedChild::spawn(executable, &args)?;
    qualification_lifecycle_event(&request.run_id.0, "spawn", Some(child.id()));
    let started = Instant::now();
    let overall_deadline = started
        .checked_add(request.timeout)
        .ok_or(EngineError::Timeout)?;
    let ready_deadline = overall_deadline.min(started + READY_TIMEOUT);

    let mut ready_seen = false;
    while !ready_seen {
        if cancel.is_cancelled() {
            cancel_child(&mut child, &request.run_id.0)?;
            return Err(EngineError::Cancelled);
        }
        if Instant::now() >= ready_deadline {
            let stderr = child.stderr_summary();
            cleanup_child(&mut child)?;
            return Err(if ready_deadline == overall_deadline {
                EngineError::Timeout
            } else {
                EngineError::ChildCrash(format!("ready timeout; diagnostics: {stderr}"))
            });
        }
        let ready_lines = match child.poll_io() {
            Ok(lines) => lines,
            Err(error) => return fail_engine_and_cleanup(&mut child, EngineError::Process(error)),
        };
        for line in ready_lines {
            let message = match decode_line(&line) {
                Ok(message) => message,
                Err(error) => return fail_protocol_and_kill(&mut child, error),
            };
            if let Err(error) = validate_ready(&message) {
                return fail_protocol_and_kill(&mut child, error);
            }
            if ready_seen {
                return fail_protocol_and_kill(
                    &mut child,
                    ProtocolError::UnexpectedMessage {
                        state: "ready-seen",
                        kind: "ready",
                    },
                );
            }
            ready_seen = true;
        }
        let exited = match child.try_wait() {
            Ok(status) => status,
            Err(error) => return fail_engine_and_cleanup(&mut child, EngineError::Process(error)),
        };
        if let Some(status) = exited {
            let stderr = child.stderr_summary();
            return fail_engine_and_cleanup(
                &mut child,
                EngineError::ChildCrash(format!(
                    "sidecar exited before ready ({status}); diagnostics: {stderr}"
                )),
            );
        }
        if !ready_seen {
            sleep_poll();
        }
    }

    let write_deadline = overall_deadline.min(Instant::now() + WRITE_TIMEOUT);
    match child.write_frame_bounded(&infer_line, write_deadline, Some(cancel)) {
        Ok(()) => {}
        Err(ProcessError::WriteCancelled) => {
            cancel_child(&mut child, &request.run_id.0)?;
            return Err(EngineError::Cancelled);
        }
        Err(ProcessError::WriteTimeout) if Instant::now() >= overall_deadline => {
            cleanup_child(&mut child)?;
            return Err(EngineError::Timeout);
        }
        Err(error) => {
            cleanup_child(&mut child)?;
            return Err(EngineError::Process(error));
        }
    }
    qualification_lifecycle_event(&request.run_id.0, "infer-written", Some(child.id()));

    let mut previous_progress = 0;
    let mut terminal: Option<ProtocolMessage> = None;
    loop {
        if cancel.is_cancelled() {
            cancel_child(&mut child, &request.run_id.0)?;
            return Err(EngineError::Cancelled);
        }
        if Instant::now() >= overall_deadline {
            timeout_child(&mut child, &request.run_id.0)?;
            return Err(EngineError::Timeout);
        }

        let running_lines = match child.poll_io() {
            Ok(lines) => lines,
            Err(error) => return fail_engine_and_cleanup(&mut child, EngineError::Process(error)),
        };
        for line in running_lines {
            let message = match decode_line(&line) {
                Ok(message) => message,
                Err(error) => return fail_protocol_and_kill(&mut child, error),
            };
            if let Err(error) = handle_running_message(
                message,
                &request,
                &mut previous_progress,
                &mut terminal,
                progress_callback,
            ) {
                return fail_engine_and_cleanup(&mut child, error);
            }
        }

        let exited = match child.try_wait() {
            Ok(status) => status,
            Err(error) => return fail_engine_and_cleanup(&mut child, EngineError::Process(error)),
        };
        if let Some(status) = exited {
            let cleanup_deadline = overall_deadline.min(Instant::now() + CLEANUP_TIMEOUT);
            let trailing_lines = child.drain_after_exit(cleanup_deadline)?;
            for line in trailing_lines {
                let message = decode_line(&line)?;
                handle_running_message(
                    message,
                    &request,
                    &mut previous_progress,
                    &mut terminal,
                    progress_callback,
                )?;
            }
            if !status.success() {
                return Err(EngineError::ChildCrash(format!(
                    "sidecar exited {status}; diagnostics: {}",
                    child.stderr_summary()
                )));
            }
            let terminal = terminal.ok_or_else(|| {
                EngineError::InvalidProtocol(ProtocolError::UnexpectedMessage {
                    state: "clean-exit-without-terminal",
                    kind: "eof",
                })
            })?;
            return terminal_to_output(terminal);
        }
        sleep_poll();
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn validate_engine_request(request: &EngineRequest<'_>) -> Result<(), EngineError> {
    super::protocol::validate_run_id(&request.run_id.0)?;
    if request.timeout.is_zero() {
        return Err(EngineError::Timeout);
    }
    let audio = request.normalized_audio;
    if audio.sample_rate_hz != SAMPLE_RATE_HZ
        || audio.channels != CHANNELS
        || audio.sample_format != SAMPLE_FORMAT
        || audio.sample_count == 0
        || audio.pcm_sha256.len() != 64
        || !audio
            .pcm_sha256
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
    {
        return Err(EngineError::InvalidPcm(
            "normalized audio identity is outside the protocol contract".into(),
        ));
    }
    if request.model.model_id != MODEL_ID
        || request.model.artifact_name != MODEL_ARTIFACT
        || request.model.byte_length != MODEL_BYTES
        || request.model.sha256 != MODEL_SHA256
    {
        return Err(EngineError::InvalidModel(
            "installed model identity differs from the pin".into(),
        ));
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn handle_running_message(
    message: ProtocolMessage,
    request: &EngineRequest<'_>,
    previous_progress: &mut u64,
    terminal: &mut Option<ProtocolMessage>,
    callback: &mut dyn FnMut(EngineProgress),
) -> Result<(), EngineError> {
    if terminal.is_some() {
        return Err(EngineError::InvalidProtocol(
            ProtocolError::UnexpectedMessage {
                state: "terminal-seen",
                kind: super::protocol::message_kind(&message),
            },
        ));
    }
    match &message {
        ProtocolMessage::Progress { .. } => {
            *previous_progress = validate_progress(
                &message,
                &request.run_id.0,
                request.normalized_audio.sample_count,
                *previous_progress,
            )?;
            callback(EngineProgress {
                completed_owned_samples: *previous_progress,
                total_samples: request.normalized_audio.sample_count,
            });
        }
        ProtocolMessage::Result { .. } => {
            validate_result(
                &message,
                &request.run_id.0,
                request.normalized_audio.sample_count,
            )?;
            *terminal = Some(message);
        }
        _ => {
            return Err(EngineError::InvalidProtocol(
                ProtocolError::UnexpectedMessage {
                    state: "running",
                    kind: super::protocol::message_kind(&message),
                },
            ))
        }
    }
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn terminal_to_output(message: ProtocolMessage) -> Result<EngineOutput, EngineError> {
    let ProtocolMessage::Result {
        status,
        words,
        seams,
        error,
        ..
    } = message
    else {
        unreachable!("validated terminal")
    };
    match status {
        ResultStatus::Error => {
            let failure = error.expect("validated error result");
            match failure.code.as_str() {
                "model-missing" => Err(EngineError::ModelMissing),
                "invalid-model" => Err(EngineError::InvalidModel(failure.message)),
                "cancelled" => Err(EngineError::Cancelled),
                "timeout" => Err(EngineError::Timeout),
                "resource-limit" => Err(EngineError::ResourceLimit(failure.message)),
                _ => Err(EngineError::ChildCrash(format!(
                    "sidecar {}: {}",
                    failure.code, failure.message
                ))),
            }
        }
        ResultStatus::Ok => Ok(EngineOutput {
            words: words
                .into_iter()
                .map(|word| EngineWord {
                    start_sample: word.start_sample.0,
                    end_sample: word.end_sample.0,
                    text: word.text,
                    confidence: word.confidence,
                })
                .collect(),
            seams,
            runtime_name: super::protocol::RUNTIME_NAME.into(),
            runtime_version: super::protocol::RUNTIME_VERSION.into(),
            runtime_revision: super::protocol::RUNTIME_REVISION.into(),
            adapter_version: super::protocol::ADAPTER_VERSION,
            word_grouping_version: super::protocol::WORD_GROUPING_VERSION,
            chunk_policy: EngineChunkPolicyIdentity {
                id: CHUNK_POLICY_ID.into(),
                version: CHUNK_POLICY_VERSION,
            },
            confidence_method: "none-v1".into(),
        }),
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn qualification_lifecycle_event(run_id: &str, event: &str, pid: Option<u32>) {
    use std::os::fd::RawFd;
    if run_id != "native-qualification"
        || std::env::var("RETAKEFORGE_ASR_QUALIFICATION_DIAGNOSTICS").as_deref() != Ok("1")
    {
        return;
    }
    let Some(fd) = std::env::var("RETAKEFORGE_ASR_QUALIFICATION_LIFECYCLE_FD")
        .ok()
        .and_then(|value| value.parse::<RawFd>().ok())
        .filter(|fd| *fd >= 3)
    else {
        return;
    };
    let line = format!("{event} {}\n", pid.unwrap_or(0));
    let mut offset = 0;
    while offset < line.len() {
        // SAFETY: the diagnostics-only test supplies a live inherited pipe descriptor. Writes are
        // smaller than PIPE_BUF and ignored if the observer disappeared.
        let written = unsafe {
            libc::write(
                fd,
                line.as_bytes()[offset..].as_ptr().cast(),
                line.len() - offset,
            )
        };
        if written > 0 {
            offset += written as usize;
        } else if written < 0
            && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
        {
            continue;
        } else {
            break;
        }
    }
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn cancel_child(child: &mut SupervisedChild, run_id: &str) -> Result<(), EngineError> {
    qualification_lifecycle_event(run_id, "cancel-observed", Some(child.id()));
    let cancel = encode_line(&ProtocolMessage::cancel(run_id.to_string())).ok();
    if let Some(cancel) = cancel {
        // The cooperative frame is best-effort because native encode does not poll it. Process-group
        // teardown is authoritative, and its result must never be hidden by a `Cancelled` outcome.
        let _ = child.write_frame_bounded(&cancel, Instant::now() + CANCEL_WRITE_TIMEOUT, None);
    }
    qualification_lifecycle_event(run_id, "sigkill-requested", Some(child.id()));
    let result = cleanup_child(child);
    qualification_lifecycle_event(
        run_id,
        if result.is_ok() {
            "reap-eof-complete"
        } else {
            "cleanup-failed"
        },
        Some(child.id()),
    );
    result
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn timeout_child(child: &mut SupervisedChild, run_id: &str) -> Result<(), EngineError> {
    cancel_child(child, run_id)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn cleanup_child(child: &mut SupervisedChild) -> Result<(), EngineError> {
    child.kill_and_reap(Instant::now() + CLEANUP_TIMEOUT)?;
    Ok(())
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn fail_engine_and_cleanup<T>(
    child: &mut SupervisedChild,
    error: EngineError,
) -> Result<T, EngineError> {
    #[cfg(test)]
    if let EngineError::InvalidProtocol(ProtocolError::UnexpectedMessage { state, kind }) = &error {
        tests::CLEANUP_TRIGGER.set(Some((*state, *kind)));
    }
    // Lifecycle cleanup failure takes precedence over the semantic/protocol failure that triggered
    // teardown. Returning the original error is safe only after reap and pipe EOF are proved.
    cleanup_child(child)?;
    Err(error)
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn fail_protocol_and_kill<T>(
    child: &mut SupervisedChild,
    error: ProtocolError,
) -> Result<T, EngineError> {
    fail_engine_and_cleanup(child, EngineError::InvalidProtocol(error))
}

#[cfg(unix)]
fn open_regular_nofollow(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(not(unix))]
fn open_regular_nofollow(path: &Path) -> std::io::Result<File> {
    let file = File::open(path)?;
    if !file.metadata()?.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    Ok(file)
}

#[cfg(unix)]
struct InheritedFd(std::os::fd::OwnedFd);

#[cfg(unix)]
impl InheritedFd {
    fn as_raw_fd_u32(&self) -> Result<u32, EngineError> {
        use std::os::fd::AsRawFd;
        u32::try_from(self.0.as_raw_fd()).map_err(|_| {
            EngineError::InvalidProtocol(ProtocolError::PcmIdentity(
                "negative inherited descriptor".into(),
            ))
        })
    }
}

#[cfg(unix)]
fn duplicate_inheritable(file: &File) -> Result<InheritedFd, EngineError> {
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
    // F_DUPFD deliberately returns an inheritable descriptor (no FD_CLOEXEC). The original stays
    // CLOEXEC and both identify the same open file object.
    let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 64) };
    if fd < 0 {
        return Err(EngineError::Process(ProcessError::Io(
            std::io::Error::last_os_error(),
        )));
    }
    // SAFETY: fcntl returned a new owned descriptor.
    Ok(InheritedFd(unsafe { OwnedFd::from_raw_fd(fd) }))
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use crate::transcription::extraction::{
        CaptureHoldPolicy, CaptureHoldRegistry, HoldObservation, TranscriptionGate,
    };
    use crate::transcription::process::script_fixture::{write_script, EscapedGroup, START};
    use sha2::{Digest, Sha256};
    use std::fs;
    #[cfg(feature = "native-transcription")]
    use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

    thread_local! {
        pub(super) static CLEANUP_TRIGGER: std::cell::Cell<Option<(&'static str, &'static str)>> = const { std::cell::Cell::new(None) };
    }

    static NONCE: AtomicU64 = AtomicU64::new(1);

    struct TempCase {
        dir: PathBuf,
    }

    impl TempCase {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "rf-b4-engine-{name}-{}-{}",
                std::process::id(),
                NONCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            Self { dir }
        }

        fn script(&self, body: &str) -> PathBuf {
            let path = self.dir.join("mock.sh");
            write_script(&path, &format!("set -eu\n{body}"));
            path
        }
    }

    impl Drop for TempCase {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    fn ready_json() -> String {
        let ProtocolMessage::Ready {
            runtime,
            build,
            limits,
            ..
        } = ProtocolMessage::ready("x86_64-unknown-linux-gnu")
        else {
            unreachable!()
        };
        serde_json::to_string(&ProtocolMessage::Ready {
            protocol_version: 1,
            runtime,
            build,
            limits,
        })
        .unwrap()
    }

    fn run_mock(case: &TempCase, script: PathBuf) -> Result<EngineOutput, EngineError> {
        let pcm_path = case.dir.join("audio.pcm");
        let pcm_bytes = vec![0_u8; 320];
        fs::write(&pcm_path, &pcm_bytes).unwrap();
        let model_path = case.dir.join("model.bin");
        fs::write(&model_path, b"mock model object").unwrap();
        let installation = VerifiedModelInstallation::fixture(model_path);
        let run = EvidenceRunId("run-test".into());
        let revision = NormalizedAudioRevision {
            sample_rate_hz: SAMPLE_RATE_HZ,
            channels: CHANNELS,
            sample_format: SAMPLE_FORMAT.into(),
            sample_count: 160,
            pcm_sha256: format!("{:x}", Sha256::digest(&pcm_bytes)),
        };
        run_sidecar(
            &script,
            EngineRequest {
                run_id: &run,
                pcm_path: &pcm_path,
                normalized_audio: &revision,
                model: &installation,
                timeout: Duration::from_secs(2),
            },
            &CancelToken::new(),
            &mut |_| {},
        )
    }

    #[test]
    fn feature_off_engine_is_typed_not_built() {
        let case = TempCase::new("not-built");
        let pcm_path = case.dir.join("missing");
        let installation = VerifiedModelInstallation::fixture(case.dir.join("missing-model"));
        let run = EvidenceRunId("r".into());
        let revision = NormalizedAudioRevision {
            sample_rate_hz: SAMPLE_RATE_HZ,
            channels: CHANNELS,
            sample_format: SAMPLE_FORMAT.into(),
            sample_count: 1,
            pcm_sha256: "0".repeat(64),
        };
        let request = EngineRequest {
            run_id: &run,
            pcm_path: &pcm_path,
            normalized_audio: &revision,
            model: &installation,
            timeout: Duration::from_secs(1),
        };
        assert!(matches!(
            NotBuiltEngine.transcribe(request, &CancelToken::new(), &mut |_| {}),
            Err(EngineError::NotBuilt)
        ));

        #[cfg(not(feature = "native-transcription"))]
        assert!(matches!(
            SidecarEngine::new(case.dir.join("unused-sidecar")).transcribe(
                EngineRequest {
                    run_id: &run,
                    pcm_path: &pcm_path,
                    normalized_audio: &revision,
                    model: &installation,
                    timeout: Duration::from_secs(1),
                },
                &CancelToken::new(),
                &mut |_| {}
            ),
            Err(EngineError::NotBuilt)
        ));
    }

    #[test]
    fn mock_child_success_requires_clean_exit_and_exact_terminal() {
        let case = TempCase::new("success");
        let ready = ready_json();
        let script = case.script(&format!(
            "printf '%s\\n' '{ready}'\nIFS= read -r request\nprintf '%s\\n' '{{\"type\":\"progress\",\"protocolVersion\":1,\"runId\":\"run-test\",\"completedOwnedSamples\":\"160\",\"totalSamples\":\"160\"}}'\nprintf '%s\\n' '{{\"type\":\"result\",\"protocolVersion\":1,\"runId\":\"run-test\",\"status\":\"ok\",\"words\":[{{\"startSample\":\"0\",\"endSample\":\"160\",\"text\":\"word\"}}]}}'"
        ));
        let output = run_mock(&case, script).unwrap();
        assert_eq!(output.words.len(), 1);
        assert_eq!(output.words[0].text, "word");
        assert!(output.seams.is_empty());

        let mut provenance = TranscriptEngineProvenance {
            engine_id: "parakeet".into(),
            adapter_version: 99,
            runtime_name: "unbound".into(),
            runtime_version: "unbound".into(),
            runtime_revision: "unbound".into(),
            word_time_unit_ms: 80,
            word_grouping_version: 99,
            chunk_policy: None,
            confidence_method: "none-v99".into(),
            precision_qualification: Some("untrusted".into()),
            precision_edits_authorized: true,
        };
        output.apply_provenance_to(&mut provenance);
        assert_eq!(provenance.engine_id, "parakeet");
        assert_eq!(provenance.word_time_unit_ms, 80);
        assert_eq!(
            provenance.chunk_policy,
            Some(TranscriptPolicyIdentity {
                id: CHUNK_POLICY_ID.into(),
                version: CHUNK_POLICY_VERSION,
            })
        );
        assert!(!provenance.precision_edits_authorized);
        assert!(provenance.precision_qualification.is_none());
    }

    #[test]
    fn sidecar_resource_limit_terminal_is_typed() {
        let case = TempCase::new("resource-limit");
        let ready = ready_json();
        let script = case.script(&format!(
            "printf '%s\\n' '{ready}'\nIFS= read -r request\nprintf '%s\\n' '{{\"type\":\"result\",\"protocolVersion\":1,\"runId\":\"run-test\",\"status\":\"error\",\"error\":{{\"code\":\"resource-limit\",\"message\":\"native token cap\"}}}}'"
        ));
        assert!(matches!(
            run_mock(&case, script),
            Err(EngineError::ResourceLimit(message)) if message == "native token cap"
        ));
    }

    #[test]
    fn duplicate_terminal_after_success_is_invalid_protocol() {
        let case = TempCase::new("duplicate");
        let ready = ready_json();
        let terminal = "{\"type\":\"result\",\"protocolVersion\":1,\"runId\":\"run-test\",\"status\":\"ok\",\"words\":[]}";
        let script = case.script(&format!(
            "printf '%s\\n' '{ready}'\nIFS= read -r request\nprintf '%s\\n' '{terminal}'\nprintf '%s\\n' '{terminal}'"
        ));
        let result = run_mock(&case, script);
        assert!(
            matches!(result, Err(EngineError::InvalidProtocol(_))),
            "duplicate terminal must fail as invalid protocol after checked cleanup: {result:?}"
        );
    }

    #[test]
    fn truncated_silent_crash_and_timeout_are_typed() {
        let case = TempCase::new("failures");
        let ready = ready_json();
        let truncated = case.script(&format!(
            "printf '%s\\n' '{ready}'\nIFS= read -r request\nprintf '{{\"type\":\"result\"'"
        ));
        assert!(run_mock(&case, truncated).is_err());

        let crash = case.script("exit 17");
        assert!(matches!(
            run_mock(&case, crash),
            Err(EngineError::ChildCrash(_))
        ));

        let silence = case.script(&format!(
            "printf '%s\\n' '{ready}'\nIFS= read -r request\nsleep 30"
        ));
        let start = Instant::now();
        assert!(matches!(
            run_mock(&case, silence),
            Err(EngineError::Timeout)
        ));
        assert!(start.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn cancellation_does_not_hide_cleanup_failure() {
        let case = TempCase::new("cleanup-failure");
        let escaped = EscapedGroup::new(&case.dir);
        let script = case.script(START);
        let mut child = SupervisedChild::spawn(&script, &[]).unwrap();
        escaped.wait_ready();

        let result = cancel_child(&mut child, "run-test");
        drop(escaped);
        let eof_deadline = Instant::now() + Duration::from_secs(5);
        while !child.pipes_eof() && Instant::now() < eof_deadline {
            child.poll_io().unwrap();
            sleep_poll();
        }

        assert!(matches!(
            result,
            Err(EngineError::Process(ProcessError::ReapTimeout))
        ));
        assert!(child.pipes_eof());
    }

    #[test]
    fn protocol_failure_does_not_hide_cleanup_failure() {
        let case = TempCase::new("protocol-cleanup-failure");
        let escaped = EscapedGroup::new(&case.dir);
        let ready = ready_json();
        let terminal =
            "{\"type\":\"result\",\"protocolVersion\":1,\"runId\":\"run-test\",\"status\":\"ok\",\"words\":[]}";
        let script = case.script(&format!(
            "{START}\nprintf '%s\\n' '{ready}'\nIFS= read -r request\nprintf '%s\\n' '{terminal}'\nprintf '%s\\n' '{terminal}'\nexec sleep 30"
        ));

        // The mock stays alive, so cleanup must start in the running-message path.
        CLEANUP_TRIGGER.set(None);
        let result = run_mock(&case, script);
        escaped.wait_ready();
        assert_eq!(CLEANUP_TRIGGER.take(), Some(("terminal-seen", "result")));

        assert!(matches!(
            result,
            Err(EngineError::Process(ProcessError::ReapTimeout))
        ));
    }

    struct Policy {
        epoch: AtomicU64,
        held: AtomicBool,
    }

    impl CaptureHoldPolicy for Policy {
        fn observe(&self) -> HoldObservation {
            HoldObservation {
                epoch: self.epoch.load(Ordering::SeqCst),
                held: self.held.load(Ordering::SeqCst),
            }
        }
    }

    #[cfg(feature = "native-transcription")]
    struct PipeLines {
        fd: OwnedFd,
        pending: Vec<u8>,
    }

    #[cfg(feature = "native-transcription")]
    impl PipeLines {
        fn new(fd: OwnedFd) -> Self {
            Self {
                fd,
                pending: Vec::new(),
            }
        }

        fn line(&mut self, timeout: Duration) -> String {
            let deadline = Instant::now() + timeout;
            loop {
                if let Some(newline) = self.pending.iter().position(|byte| *byte == b'\n') {
                    let mut line = self.pending.drain(..=newline).collect::<Vec<_>>();
                    line.pop();
                    return String::from_utf8(line).expect("qualification event is UTF-8");
                }
                assert!(
                    Instant::now() < deadline,
                    "qualification lifecycle event deadline expired"
                );
                poll_readable(self.fd.as_raw_fd(), deadline);
                let mut buffer = [0_u8; 256];
                // SAFETY: fd is an owned pipe read end and the output buffer is valid.
                let read = unsafe {
                    libc::read(
                        self.fd.as_raw_fd(),
                        buffer.as_mut_ptr().cast(),
                        buffer.len(),
                    )
                };
                if read > 0 {
                    self.pending.extend_from_slice(&buffer[..read as usize]);
                    assert!(
                        self.pending.len() <= 4096,
                        "qualification event pipe flooded"
                    );
                } else if read < 0
                    && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                {
                    continue;
                } else {
                    panic!("qualification lifecycle pipe closed before event");
                }
            }
        }
    }

    #[cfg(feature = "native-transcription")]
    fn poll_readable(fd: RawFd, deadline: Instant) {
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let timeout_ms = i32::try_from(remaining.as_millis().min(i32::MAX as u128))
                .unwrap_or(i32::MAX)
                .max(1);
            let mut descriptor = libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: descriptor points to one initialized pollfd for the duration of the call.
            let result = unsafe { libc::poll(&mut descriptor, 1, timeout_ms) };
            if result > 0 && descriptor.revents & libc::POLLIN != 0 {
                return;
            }
            if result < 0
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
            {
                continue;
            }
            assert!(result > 0, "qualification pipe poll deadline expired");
            panic!(
                "qualification pipe became unreadable: {}",
                descriptor.revents
            );
        }
    }

    #[cfg(feature = "native-transcription")]
    fn read_phase_marker(fd: RawFd, timeout: Duration) {
        let deadline = Instant::now() + timeout;
        poll_readable(fd, deadline);
        let mut marker = 0_u8;
        // SAFETY: fd is a live pipe read end and marker is a valid one-byte output.
        let read = unsafe { libc::read(fd, (&mut marker as *mut u8).cast(), 1) };
        assert_eq!(read, 1, "qualification phase marker read failed");
        assert_eq!(marker, 1, "qualification phase marker differs");
    }

    #[cfg(feature = "native-transcription")]
    fn inheritable_pipe() -> (OwnedFd, OwnedFd) {
        let mut descriptors = [-1; 2];
        // SAFETY: descriptors has room for two returned descriptors.
        assert_eq!(
            unsafe { libc::pipe2(descriptors.as_mut_ptr(), libc::O_CLOEXEC) },
            0
        );
        let inherited = unsafe { libc::fcntl(descriptors[1], libc::F_DUPFD, 128) };
        assert!(inherited >= 0, "duplicate qualification write descriptor");
        // SAFETY: the original write descriptor is no longer needed after duplication.
        unsafe { libc::close(descriptors[1]) };
        // SAFETY: all three descriptors are newly owned by this helper.
        let read = unsafe { OwnedFd::from_raw_fd(descriptors[0]) };
        let write = unsafe { OwnedFd::from_raw_fd(inherited) };
        let flags = unsafe { libc::fcntl(write.as_raw_fd(), libc::F_GETFL) };
        assert!(flags >= 0);
        assert_eq!(
            unsafe { libc::fcntl(write.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) },
            0
        );
        (read, write)
    }

    #[cfg(feature = "native-transcription")]
    fn hash_file(path: &Path) -> (u64, String) {
        use std::io::Read;
        let mut file = File::open(path).expect("open qualification input");
        let bytes = file.metadata().expect("qualification metadata").len();
        let mut digest = Sha256::new();
        let mut buffer = [0_u8; 64 * 1024];
        loop {
            let read = file.read(&mut buffer).expect("hash qualification input");
            if read == 0 {
                break;
            }
            digest.update(&buffer[..read]);
        }
        (bytes, format!("{:x}", digest.finalize()))
    }

    #[cfg(feature = "native-transcription")]
    fn rss_kib(pid: u32) -> Option<u64> {
        let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        status.lines().find_map(|line| {
            line.strip_prefix("VmRSS:")?
                .split_ascii_whitespace()
                .next()?
                .parse()
                .ok()
        })
    }

    #[cfg(feature = "native-transcription")]
    fn read_cgroup_peak(relative: &str) -> Option<u64> {
        let path = Path::new("/sys/fs/cgroup")
            .join(relative.trim_start_matches('/'))
            .join("memory.peak");
        fs::read_to_string(path).ok()?.trim().parse().ok()
    }

    #[cfg(feature = "native-transcription")]
    fn cgroup_memory_peak(pid: u32) -> Option<(String, u64)> {
        let cgroup = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
        let relative = cgroup.lines().find_map(|line| line.strip_prefix("0::"))?;
        if relative.split('/').any(|part| part == "..") {
            return None;
        }
        Some((relative.into(), read_cgroup_peak(relative)?))
    }

    #[cfg(feature = "native-transcription")]
    struct QualificationEnv(Vec<(&'static str, Option<std::ffi::OsString>)>);

    #[cfg(feature = "native-transcription")]
    impl QualificationEnv {
        fn install(values: &[(&'static str, String)]) -> Self {
            let previous = values
                .iter()
                .map(|(key, value)| {
                    let previous = std::env::var_os(key);
                    std::env::set_var(key, value);
                    (*key, previous)
                })
                .collect();
            Self(previous)
        }
    }

    #[cfg(feature = "native-transcription")]
    impl Drop for QualificationEnv {
        fn drop(&mut self) {
            for (key, value) in self.0.drain(..).rev() {
                if let Some(value) = value {
                    std::env::set_var(key, value);
                } else {
                    std::env::remove_var(key);
                }
            }
        }
    }

    struct CountingEngine(AtomicU64);

    impl TranscriptionEngine for CountingEngine {
        fn transcribe(
            &self,
            _request: EngineRequest<'_>,
            _cancel: &CancelToken,
            _progress: &mut dyn FnMut(EngineProgress),
        ) -> Result<EngineOutput, EngineError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(EngineOutput {
                words: vec![],
                seams: vec![],
                runtime_name: "mock".into(),
                runtime_version: "1".into(),
                runtime_revision: "1".into(),
                adapter_version: ADAPTER_VERSION,
                word_grouping_version: WORD_GROUPING_VERSION,
                chunk_policy: EngineChunkPolicyIdentity {
                    id: CHUNK_POLICY_ID.into(),
                    version: CHUNK_POLICY_VERSION,
                },
                confidence_method: "none-v1".into(),
            })
        }
    }

    #[cfg(feature = "native-transcription")]
    #[test]
    #[ignore = "requires the exact local model, staged release sidecar, and synthetic PCM"]
    fn staged_sidecar_capture_preemption_is_reaped_through_session_engine_path() {
        use std::io::Write;

        let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repository root");
        let executable =
            repository.join("src-tauri/binaries/retakeforge-asr-x86_64-unknown-linux-gnu");
        let stage_manifest = repository
            .join("src-tauri/binaries/retakeforge-asr-x86_64-unknown-linux-gnu.stage.json");
        let model_path = PathBuf::from(
            std::env::var_os("RETAKEFORGE_TEST_MODEL").expect("exact local model path"),
        );
        let pcm_path = PathBuf::from(
            std::env::var_os("RETAKEFORGE_ASR_QUALIFICATION_PCM")
                .expect("synthetic qualification PCM path"),
        );
        assert_eq!(
            fs::metadata(&model_path).expect("model metadata").len(),
            MODEL_BYTES
        );
        let (pcm_bytes, pcm_sha256) = hash_file(&pcm_path);
        assert!(pcm_bytes > 0 && pcm_bytes % 2 == 0);
        let (sidecar_bytes, sidecar_sha256) = hash_file(&executable);
        let (_, stage_manifest_sha256) = hash_file(&stage_manifest);

        let (phase_read, phase_write) = inheritable_pipe();
        let (lifecycle_read, lifecycle_write) = inheritable_pipe();
        let _environment = QualificationEnv::install(&[
            ("RETAKEFORGE_ASR_QUALIFICATION_DIAGNOSTICS", "1".into()),
            (
                "RETAKEFORGE_ASR_QUALIFICATION_PHASE_FD",
                phase_write.as_raw_fd().to_string(),
            ),
            (
                "RETAKEFORGE_ASR_QUALIFICATION_LIFECYCLE_FD",
                lifecycle_write.as_raw_fd().to_string(),
            ),
        ]);

        let policy = Policy {
            epoch: AtomicU64::new(0),
            held: AtomicBool::new(false),
        };
        let registry = CaptureHoldRegistry::new();
        let gate = TranscriptionGate::new(1);
        let token = CancelToken::new();
        let lease =
            TranscriptionSessionLease::acquire(&policy, &registry, &gate, token.clone()).unwrap();
        let model = VerifiedModelInstallation::fixture(model_path.clone());
        let revision = NormalizedAudioRevision {
            sample_rate_hz: SAMPLE_RATE_HZ,
            channels: CHANNELS,
            sample_format: SAMPLE_FORMAT.into(),
            sample_count: pcm_bytes / 2,
            pcm_sha256,
        };
        let run = EvidenceRunId("native-qualification".into());
        let engine = SidecarEngine::new(executable.clone());
        let started = Instant::now();
        let mut lifecycle = PipeLines::new(lifecycle_read);
        let event = |line: String, expected: &str| -> u32 {
            let mut parts = line.split_ascii_whitespace();
            assert_eq!(parts.next(), Some(expected));
            let pid = parts
                .next()
                .expect("event pid")
                .parse::<u32>()
                .expect("numeric event pid");
            assert!(parts.next().is_none());
            pid
        };

        let (
            result,
            child_pid,
            infer_written_at,
            encoder_begin_at,
            cancel_requested_at,
            cancel_observed_at,
            sigkill_requested_at,
            reap_eof_complete_at,
            rss_at_cancel_kib,
            cgroup_path,
            cgroup_peak_before,
        ) = std::thread::scope(|scope| {
            let handle = scope.spawn(|| {
                transcribe_with_session(
                    &lease,
                    &engine,
                    EngineRequest {
                        run_id: &run,
                        pcm_path: &pcm_path,
                        normalized_audio: &revision,
                        model: &model,
                        timeout: Duration::from_secs(180),
                    },
                    &mut |_| {},
                )
            });

            let child_pid = event(lifecycle.line(Duration::from_secs(10)), "spawn");
            let infer_pid = event(lifecycle.line(Duration::from_secs(10)), "infer-written");
            assert_eq!(infer_pid, child_pid);
            let infer_written_at = started.elapsed();

            read_phase_marker(phase_read.as_raw_fd(), Duration::from_secs(180));
            let encoder_begin_at = started.elapsed();
            let rss_at_cancel_kib = rss_kib(child_pid).expect("resident sidecar RSS");
            let (cgroup_path, cgroup_peak_before) = cgroup_memory_peak(child_pid)
                .map_or((None, None), |(path, peak)| (Some(path), Some(peak)));

            let cancel_requested_at = started.elapsed();
            policy.epoch.store(1, Ordering::SeqCst);
            policy.held.store(true, Ordering::SeqCst);
            registry.begin_hold("native-qualification-capture-preemption");
            assert!(token.is_cancelled());

            let cancel_pid = event(lifecycle.line(Duration::from_secs(2)), "cancel-observed");
            let cancel_observed_at = started.elapsed();
            let signal_pid = event(lifecycle.line(Duration::from_secs(2)), "sigkill-requested");
            let sigkill_requested_at = started.elapsed();
            let reaped_pid = event(lifecycle.line(Duration::from_secs(2)), "reap-eof-complete");
            let reap_eof_complete_at = started.elapsed();
            assert_eq!(cancel_pid, child_pid);
            assert_eq!(signal_pid, child_pid);
            assert_eq!(reaped_pid, child_pid);

            let result = handle.join().expect("engine qualification thread");
            (
                result,
                child_pid,
                infer_written_at,
                encoder_begin_at,
                cancel_requested_at,
                cancel_observed_at,
                sigkill_requested_at,
                reap_eof_complete_at,
                rss_at_cancel_kib,
                cgroup_path,
                cgroup_peak_before,
            )
        });

        assert!(matches!(
            result,
            Err(SessionEngineError::Engine(EngineError::Cancelled))
        ));
        let request_to_reap = reap_eof_complete_at - cancel_requested_at;
        let signal_to_reap = reap_eof_complete_at - sigkill_requested_at;
        assert!(
            request_to_reap < Duration::from_millis(500),
            "capture request to reap+EOF exceeded 500 ms: {request_to_reap:?}"
        );
        assert!(
            signal_to_reap < Duration::from_millis(500),
            "SIGKILL request to reap+EOF exceeded 500 ms: {signal_to_reap:?}"
        );
        // SAFETY: signal 0 performs an existence check without delivering a signal.
        let pid_probe = unsafe { libc::kill(child_pid as i32, 0) };
        assert_eq!(pid_probe, -1);
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ESRCH),
            "sidecar PID still exists after checked cleanup"
        );
        assert_eq!(registry.hold_epoch(), 1);
        assert_eq!(
            gate.admitted(),
            1,
            "lease remains held until test scope exits"
        );

        let cgroup_peak_after = cgroup_path
            .as_deref()
            .and_then(read_cgroup_peak)
            .or(cgroup_peak_before);
        let evidence = serde_json::json!({
            "schemaVersion": 1,
            "qualification": "real-sidecar-engine-session-capture-preemption",
            "nativeModelInferenceChildProcesses": 1,
            "sidecar": {
                "relativePath": "src-tauri/binaries/retakeforge-asr-x86_64-unknown-linux-gnu",
                "byteLength": sidecar_bytes.to_string(),
                "sha256": sidecar_sha256,
                "stageManifestSha256": stage_manifest_sha256,
                "pid": child_pid,
                "target": "x86_64-unknown-linux-gnu",
            },
            "model": {
                "modelId": MODEL_ID,
                "artifactName": MODEL_ARTIFACT,
                "byteLength": MODEL_BYTES.to_string(),
                "sha256": MODEL_SHA256,
                "fullDigestVerifiedByChildBeforeEncoderBegin": true,
            },
            "pcm": {
                "syntheticOnly": true,
                "sampleCount": revision.sample_count.to_string(),
                "sha256": revision.pcm_sha256,
            },
            "eventsElapsedMicros": {
                "inferRequestWritten": infer_written_at.as_micros().to_string(),
                "nativeEncoderBegin": encoder_begin_at.as_micros().to_string(),
                "capturePreemptionRequested": cancel_requested_at.as_micros().to_string(),
                "cancelObserved": cancel_observed_at.as_micros().to_string(),
                "sigkillRequested": sigkill_requested_at.as_micros().to_string(),
                "directChildReapedAndPipesEof": reap_eof_complete_at.as_micros().to_string(),
            },
            "latencyMicros": {
                "captureRequestToReapAndEof": request_to_reap.as_micros().to_string(),
                "sigkillRequestToReapAndEof": signal_to_reap.as_micros().to_string(),
            },
            "memory": {
                "residentRssKiBAtCancellation": rss_at_cancel_kib.to_string(),
                "cgroupV2Path": cgroup_path,
                "cgroupMemoryPeakBytesBeforeCancellation": cgroup_peak_before.map(|value| value.to_string()),
                "cgroupMemoryPeakBytesAfterCleanup": cgroup_peak_after.map(|value| value.to_string()),
                "cgroupCaveat": "The guarded Cargo command cgroup may include the test harness as well as the sidecar.",
            },
            "cleanup": {
                "signal": "SIGKILL-process-group",
                "directChildReaped": true,
                "stdoutEof": true,
                "stderrEof": true,
                "pidAbsentAfterReap": true,
                "typedOutcome": "EngineError::Cancelled",
            },
            "authorization": {
                "transcriptGroundTruth": false,
                "acousticSilence": false,
                "frameAccuracy": false,
                "precisionEdits": false,
            },
        });
        let leaf = std::env::var("RETAKEFORGE_ASR_QUALIFICATION_RUN")
            .expect("unique qualification evidence leaf");
        assert!(
            leaf.starts_with("run-")
                && leaf.len() <= 96
                && leaf
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        );
        let output_dir = repository.join(".workspace/b4-seam-diagnostic").join(leaf);
        let metadata = fs::symlink_metadata(&output_dir).expect("pre-created evidence directory");
        assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
        let output_path = output_dir.join("engine-cancellation-observation.json");
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output_path)
            .expect("create engine cancellation evidence");
        serde_json::to_writer_pretty(&mut output, &evidence).unwrap();
        output.write_all(b"\n").unwrap();
        output.sync_all().unwrap();
        println!("ASR_ENGINE_CANCELLATION_EVIDENCE {evidence}");
    }

    #[test]
    fn capture_between_extraction_return_and_inference_prevents_engine_start() {
        let case = TempCase::new("lease-race");
        let policy = Policy {
            epoch: AtomicU64::new(0),
            held: AtomicBool::new(false),
        };
        let registry = CaptureHoldRegistry::new();
        let gate = TranscriptionGate::new(1);
        let token = CancelToken::new();
        let lease = TranscriptionSessionLease::acquire(&policy, &registry, &gate, token).unwrap();

        // Models the exact handoff gap: extraction returned, then capture began before inference was called.
        policy.epoch.store(1, Ordering::SeqCst);
        policy.held.store(true, Ordering::SeqCst);
        registry.begin_hold("test-capture-start");

        let run = EvidenceRunId("r".into());
        let revision = NormalizedAudioRevision {
            sample_rate_hz: SAMPLE_RATE_HZ,
            channels: CHANNELS,
            sample_format: SAMPLE_FORMAT.into(),
            sample_count: 1,
            pcm_sha256: "0".repeat(64),
        };
        let model = VerifiedModelInstallation::fixture(case.dir.join("model"));
        let engine = CountingEngine(AtomicU64::new(0));
        let result = transcribe_with_session(
            &lease,
            &engine,
            EngineRequest {
                run_id: &run,
                pcm_path: Path::new("unused"),
                normalized_audio: &revision,
                model: &model,
                timeout: Duration::from_secs(1),
            },
            &mut |_| {},
        );
        assert!(matches!(result, Err(SessionEngineError::Session(_))));
        assert_eq!(engine.0.load(Ordering::SeqCst), 0);
    }
}
