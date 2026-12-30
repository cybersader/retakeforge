//! Tauri IPC and the backend-owned manual transcription pipeline.
//!
//! IPC accepts identity and a locally selected model source only. Media ranges,
//! project paths, executable paths, provenance, and eligibility are derived and
//! re-authorized by the backend.

use super::artifact::{
    validate_transcript_artifact, EvidenceRunId, TranscriptArtifact, TranscriptEngineProvenance,
    TranscriptFailureSummary, TranscriptLanguage, TranscriptLanguageSource, TranscriptPhase,
    TranscriptSegment, TranscriptSegmentId, TranscriptStatus, TranscriptStatusRecord,
    TranscriptUpdatedPayload, TranscriptWord, TranscriptWordId, TRANSCRIPT_SCHEMA_VERSION,
};
use super::coordinator::{
    AdmissionPublication, ClaimCommitError, CoordinatorError, FrozenTake, JobAction, JobIdentity,
    LifecycleBarrier, LifecycleScope, TranscriptionCoordinator, TranscriptionJob,
};
use super::engine::{
    transcribe_with_session, EngineError, EngineOutput, EngineRequest, EngineWord,
    SessionEngineError, SidecarEngine, TranscriptionEngine,
};
use super::extraction::{
    extract_take_audio_with_lease, DecoderProgram, DiskProbeProgram, ExtractedAudio,
    ExtractionError, ExtractionRequest, ExtractionStage, TranscriptionSessionLease,
    TRANSCRIPTION_GATE,
};
use super::model_import::{
    import_pinned_model, pinned_model_attribution, verify_pinned_model, ModelAttribution,
    ModelImportError, ModelImportStatus, VerifiedModelInstallation,
};
use super::storage::{
    install_owned_transcript_artifact_checked, load_optional_owned_transcript_artifact,
    open_transcript_storage, read_owned_transcript_status, write_owned_transcript_status,
    CheckedTranscriptInstallError, LoadedTranscriptArtifact, TranscriptArtifactSource,
    TranscriptInstallOutcome,
};
use crate::take_media::TakeMediaResolver;
use crate::timeaxis::{PcmMapError, PcmMs, TakeMs};
use crate::types::{ProjectId, TakeId, TakeOwnershipId, TakeRef};
use crate::AppState;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use tauri::{AppHandle, Emitter, Manager, State};

const TRANSCRIPT_EVENT: &str = "transcript-updated";

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptionCommandError {
    pub code: String,
    pub message: String,
}

impl TranscriptionCommandError {
    fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TranscriptionCancelRequest {
    pub project_id: ProjectId,
    pub take_id: TakeId,
    pub take_ownership_id: TakeOwnershipId,
    #[serde(with = "super::artifact::u64_decimal")]
    pub generation: u64,
    pub active_run_id: EvidenceRunId,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptLoadPayload {
    pub artifact: TranscriptArtifact,
    pub source: TranscriptArtifactSource,
    pub recovery_reason: Option<TranscriptFailureSummary>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RuntimeAvailability {
    NotBuilt,
    UnsupportedRuntime,
    SidecarMissing,
    Available,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InstalledModelStatus {
    Installed,
    NotInstalled,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelAttributionPayload {
    pub model_id: String,
    pub artifact_name: String,
    pub creator: String,
    pub license: String,
    pub conversion_creator: String,
    pub modification_statement: String,
    pub no_endorsement_statement: String,
}

impl From<ModelAttribution> for ModelAttributionPayload {
    fn from(value: ModelAttribution) -> Self {
        Self {
            model_id: value.model_id,
            artifact_name: value.artifact_name,
            creator: value.creator,
            license: value.license,
            conversion_creator: value.conversion_creator,
            modification_statement: value.modification_statement,
            no_endorsement_statement: value.no_endorsement_statement,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptionModelStatusPayload {
    pub runtime_status: RuntimeAvailability,
    pub model_status: InstalledModelStatus,
    pub attribution: ModelAttributionPayload,
    pub error: Option<TranscriptFailureSummary>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModelImportResultStatus {
    Installed,
    AlreadyInstalled,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptionModelImportPayload {
    pub status: ModelImportResultStatus,
    pub model: TranscriptionModelStatusPayload,
}

#[derive(Debug)]
struct PipelineFailure {
    failure: TranscriptFailureSummary,
    commit_claimed: bool,
}

impl PipelineFailure {
    fn before_commit(failure: TranscriptFailureSummary) -> Self {
        Self {
            failure,
            commit_claimed: false,
        }
    }

    fn after_claim(failure: TranscriptFailureSummary) -> Self {
        Self {
            failure,
            commit_claimed: true,
        }
    }
}

#[tauri::command]
pub async fn transcription_start(
    take_ref: TakeRef,
    expected_take_ownership_id: TakeOwnershipId,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<TranscriptUpdatedPayload, TranscriptionCommandError> {
    ensure_runtime_available(state.transcription.sidecar_path())?;
    let sink = AppTranscriptEventSink(&app_handle);
    match admit_transcription(state.inner(), take_ref, &expected_take_ownership_id, &sink) {
        Ok(publication) => {
            schedule_optional_action(&app_handle, &state.transcription, publication.action);
            Ok(publication.payload)
        }
        Err(failed) => {
            schedule_optional_action(&app_handle, &state.transcription, failed.action);
            Err(failed.error)
        }
    }
}

trait TranscriptEventSink {
    fn emit(&self, payload: &TranscriptUpdatedPayload);
}

struct AppTranscriptEventSink<'a>(&'a AppHandle);

impl TranscriptEventSink for AppTranscriptEventSink<'_> {
    fn emit(&self, payload: &TranscriptUpdatedPayload) {
        let _ = self.0.emit(TRANSCRIPT_EVENT, payload);
    }
}

#[derive(Debug)]
struct StartFailure {
    error: TranscriptionCommandError,
    action: Option<JobAction>,
}

fn admit_transcription(
    state: &AppState,
    take_ref: TakeRef,
    expected_take_ownership_id: &TakeOwnershipId,
    sink: &dyn TranscriptEventSink,
) -> Result<AdmissionPublication, StartFailure> {
    let fail = |error| StartFailure {
        error,
        action: None,
    };
    if state.hold_active() {
        return Err(fail(TranscriptionCommandError::new(
            "capture-held",
            "Stop capture or Delay Loop before transcribing a take.",
        )));
    }

    let context = current_project_context(state, take_ref.project).map_err(&fail)?;
    let take_ownership_id =
        current_take_ownership(state, &take_ref, expected_take_ownership_id).map_err(&fail)?;
    // A freshly minted owner is not evidence authority until the complete Project containing it has
    // reached durable storage. This read occurs before coordinator reservation and publication.
    ensure_persisted_take_ownership(&context, &take_ref, &take_ownership_id).map_err(&fail)?;

    // Media identity snapshot. No payload, hash, or native work occurs here.
    let resolver = TakeMediaResolver::new(
        &state.project,
        &state.buffer,
        &state.spool,
        &state.archived_spools,
        &state.data_dir,
    );
    let frozen_identity = resolver
        .freeze_take_identity(&take_ref)
        .map_err(map_take_start_error)
        .map_err(&fail)?;
    let source_id = frozen_identity
        .source_id
        .ok_or_else(|| {
            TranscriptionCommandError::new(
                "empty-take",
                "A take with no recorded media cannot be transcribed.",
            )
        })
        .map_err(&fail)?;
    let project_dir = context.project_dir.clone();

    // Status/artifact reads happen before admission but spawn no worker and hold no
    // app-data lock. The coordinator still authoritatively reserves the bounded slot
    // before any extraction/inference worker is created.
    let take_id = take_ref.take.to_string();
    let persisted_status = read_owned_transcript_status(&project_dir, &take_id, &take_ownership_id)
        .map_err(|_| storage_command_error())
        .map_err(&fail)?;
    let historical =
        load_optional_owned_transcript_artifact(&project_dir, &take_id, &take_ownership_id)
            .map_err(|_| storage_command_error())
            .map_err(&fail)?;
    context.ensure_current(state).map_err(&fail)?;
    let persisted_generation = persisted_status
        .as_ref()
        .map(|status| status.generation)
        .unwrap_or(0);
    let historical_schema = historical
        .as_ref()
        .map(|loaded| loaded.artifact.schema_version);

    let admission = state
        .transcription
        .reserve(
            FrozenTake {
                take_ref,
                take_ownership_id,
                project_dir,
                media_revision: frozen_identity.revision,
                media_source_id: source_id.to_hex(),
            },
            persisted_generation,
            historical_schema,
        )
        .map_err(map_coordinator_command_error)
        .map_err(&fail)?;

    if let Err(error) = state
        .transcription
        .validate_admission(&admission.job.identity, || {
            validate_current_identity(state, &admission.job, None)
        })
    {
        let action = state
            .transcription
            .finish_admission(&admission.job.identity, false)
            .ok()
            .flatten();
        return Err(StartFailure {
            error: map_claim_command_error(error),
            action,
        });
    }

    let status = status_record(
        &admission.job.identity.take_ownership_id,
        &admission.payload,
    );
    if write_owned_transcript_status(
        &admission.job.frozen.project_dir,
        &admission.job.identity.take_id.to_string(),
        &admission.job.identity.take_ownership_id,
        &status,
    )
    .is_err()
    {
        let action = state
            .transcription
            .finish_admission(&admission.job.identity, false)
            .ok()
            .flatten();
        return Err(StartFailure {
            error: storage_command_error(),
            action,
        });
    }

    state
        .transcription
        .finish_admission(&admission.job.identity, true)
        .map_err(map_coordinator_command_error)
        .map_err(&fail)?;
    if let Some(payload) = state
        .transcription
        .begin_initial_publication(&admission.job.identity)
        .map_err(map_coordinator_command_error)
        .map_err(&fail)?
    {
        sink.emit(&payload);
    }
    state
        .transcription
        .finish_initial_publication(&admission.job.identity)
        .map_err(map_coordinator_command_error)
        .map_err(&fail)
}

#[tauri::command]
pub async fn transcription_cancel(
    request: TranscriptionCancelRequest,
    app_handle: AppHandle,
    state: State<'_, AppState>,
) -> Result<TranscriptUpdatedPayload, TranscriptionCommandError> {
    let take_ref = TakeRef {
        project: request.project_id,
        segment: find_take_segment(&state, request.project_id, request.take_id)?,
        take: request.take_id,
    };
    current_take_ownership(&state, &take_ref, &request.take_ownership_id)?;
    let outcome = state
        .transcription
        .request_cancel(
            request.project_id,
            request.take_id,
            &request.take_ownership_id,
            request.generation,
            &request.active_run_id,
        )
        .map_err(map_coordinator_command_error)?;
    schedule_optional_action(&app_handle, &state.transcription, outcome.action);
    Ok(outcome.payload)
}

#[tauri::command]
pub async fn transcription_status(
    take_ref: TakeRef,
    expected_take_ownership_id: TakeOwnershipId,
    app_handle: AppHandle,
) -> Result<TranscriptUpdatedPayload, TranscriptionCommandError> {
    let join = tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        status_sync(&state, take_ref, &expected_take_ownership_id)
    });
    join.await.map_err(|_| worker_join_error())?
}

#[tauri::command]
pub async fn transcript_load(
    take_ref: TakeRef,
    expected_take_ownership_id: TakeOwnershipId,
    app_handle: AppHandle,
) -> Result<Option<TranscriptLoadPayload>, TranscriptionCommandError> {
    let join = tauri::async_runtime::spawn_blocking(move || {
        let state = app_handle.state::<AppState>();
        let context = current_project_context(&state, take_ref.project)?;
        let take_ownership_id =
            current_take_ownership(&state, &take_ref, &expected_take_ownership_id)?;
        let loaded = load_optional_owned_transcript_artifact(
            &context.project_dir,
            &take_ref.take.to_string(),
            &take_ownership_id,
        )
        .map_err(|_| storage_command_error())?;
        context.ensure_current(&state)?;
        let range = current_take_range(&state, &take_ref)?;
        let loaded = loaded.filter(|loaded| describes(&loaded.artifact, range));
        Ok(loaded.map(load_payload))
    });
    join.await.map_err(|_| worker_join_error())?
}

#[tauri::command]
pub async fn transcription_model_status(
    app_handle: AppHandle,
) -> Result<TranscriptionModelStatusPayload, TranscriptionCommandError> {
    let state = app_handle.state::<AppState>();
    let permit = state
        .transcription
        .begin_model_operation()
        .map_err(map_coordinator_command_error)?;
    let data_dir = state.data_dir.clone();
    let sidecar = state.transcription.sidecar_path().to_path_buf();
    drop(state);
    let join = tauri::async_runtime::spawn_blocking(move || {
        let runtime_status = runtime_availability(&sidecar);
        let result = verify_pinned_model(&data_dir, permit.cancel_token());
        model_status_from_result(runtime_status, result)
    });
    join.await.map_err(|_| worker_join_error())
}

#[tauri::command]
pub async fn transcription_model_import(
    source_path: String,
    attribution_confirmed: bool,
    app_handle: AppHandle,
) -> Result<TranscriptionModelImportPayload, TranscriptionCommandError> {
    if !attribution_confirmed {
        return Err(TranscriptionCommandError::new(
            "attribution-required",
            "Confirm the displayed model attribution and license before importing.",
        ));
    }
    let state = app_handle.state::<AppState>();
    let permit = state
        .transcription
        .begin_model_operation()
        .map_err(map_coordinator_command_error)?;
    let data_dir = state.data_dir.clone();
    let sidecar = state.transcription.sidecar_path().to_path_buf();
    drop(state);
    let source = PathBuf::from(source_path);
    let join = tauri::async_runtime::spawn_blocking(move || {
        let outcome = import_pinned_model(&data_dir, &source, permit.cancel_token())
            .map_err(map_model_import_command_error)?;
        let status = match outcome.status {
            ModelImportStatus::Installed => ModelImportResultStatus::Installed,
            ModelImportStatus::AlreadyInstalled => ModelImportResultStatus::AlreadyInstalled,
        };
        Ok(TranscriptionModelImportPayload {
            status,
            model: TranscriptionModelStatusPayload {
                runtime_status: runtime_availability(&sidecar),
                model_status: InstalledModelStatus::Installed,
                attribution: outcome.attribution.into(),
                error: None,
            },
        })
    });
    join.await.map_err(|_| worker_join_error())?
}

/// The first and the last group of the Take as it is now.
fn current_take_range(
    state: &AppState,
    take_ref: &TakeRef,
) -> Result<(u64, u64), TranscriptionCommandError> {
    let project = state.project.read().map_err(|_| project_command_error())?;
    let mut takes = project.segments.iter().flat_map(|segment| &segment.takes);
    let take = takes.find(|take| take.id == take_ref.take);
    let range = &take.ok_or_else(take_not_found_error)?.buffer_range;
    Ok((range.first_gop_index, range.last_gop_index))
}

/// Were these words spoken in exactly this footage? Rewind, Undo and Redo can move the ends of a Take.
/// A group never changes, so the same ends mean the same footage, also after Undo and Redo again.
fn describes(artifact: &TranscriptArtifact, range: (u64, u64)) -> bool {
    let revision = &artifact.media_revision;
    (revision.first_seq.0, revision.last_seq.0) == range
}

fn status_sync(
    state: &AppState,
    take_ref: TakeRef,
    expected_take_ownership_id: &TakeOwnershipId,
) -> Result<TranscriptUpdatedPayload, TranscriptionCommandError> {
    let payload = stored_status(state, take_ref.clone(), expected_take_ownership_id)?;
    if payload.status != TranscriptStatus::Ok {
        return Ok(payload);
    }
    let context = current_project_context(state, take_ref.project)?;
    let owner = current_take_ownership(state, &take_ref, expected_take_ownership_id)?;
    let take_id = take_ref.take.to_string();
    let loaded = load_optional_owned_transcript_artifact(&context.project_dir, &take_id, &owner)
        .map_err(|_| storage_command_error())?;
    let range = current_take_range(state, &take_ref)?;
    if loaded.is_none_or(|loaded| describes(&loaded.artifact, range)) {
        return Ok(payload);
    }
    Ok(TranscriptUpdatedPayload {
        status: TranscriptStatus::None,
        active_run_id: None,
        stale_artifact_available: true,
        ..payload
    })
}

fn stored_status(
    state: &AppState,
    take_ref: TakeRef,
    expected_take_ownership_id: &TakeOwnershipId,
) -> Result<TranscriptUpdatedPayload, TranscriptionCommandError> {
    let context = current_project_context(state, take_ref.project)?;
    let take_ownership_id = current_take_ownership(state, &take_ref, expected_take_ownership_id)?;
    if let Some(payload) = state
        .transcription
        .current_payload(&take_ownership_id)
        .map_err(map_coordinator_command_error)?
    {
        context.ensure_current(state)?;
        return Ok(payload);
    }
    let take_id = take_ref.take.to_string();
    let status = read_owned_transcript_status(&context.project_dir, &take_id, &take_ownership_id)
        .map_err(|_| storage_command_error())?;
    let loaded =
        load_optional_owned_transcript_artifact(&context.project_dir, &take_id, &take_ownership_id)
            .map_err(|_| storage_command_error())?;
    context.ensure_current(state)?;
    Ok(derive_status_payload(take_ref, status, loaded))
}

fn derive_status_payload(
    take_ref: TakeRef,
    status: Option<TranscriptStatusRecord>,
    loaded: Option<LoadedTranscriptArtifact>,
) -> TranscriptUpdatedPayload {
    let artifact = loaded.as_ref().map(|loaded| &loaded.artifact);
    let artifact_schema_version = artifact.map(|artifact| artifact.schema_version);
    match status {
        Some(status) => {
            // A same-run artifact overrides only advisory publication loss: queued
            // status left behind by a successful install, or startup's interrupted
            // rewrite of that queued status. An explicit install failure remains failed.
            let artifact_is_same_run = artifact
                .is_some_and(|artifact| status.active_run_id.as_ref() == Some(&artifact.run_id));
            let recoverable_advisory = status.status == TranscriptStatus::Pending
                || (status.status == TranscriptStatus::Failed
                    && status
                        .failure
                        .as_ref()
                        .is_some_and(|failure| failure.code == "interrupted"));
            if artifact_is_same_run && recoverable_advisory {
                return TranscriptUpdatedPayload {
                    project_id: take_ref.project,
                    take_id: take_ref.take,
                    generation: status.generation,
                    status: TranscriptStatus::Ok,
                    phase: None,
                    progress: None,
                    active_run_id: status.active_run_id,
                    artifact_schema_version,
                    stale_artifact_available: false,
                    error: None,
                };
            }
            TranscriptUpdatedPayload {
                project_id: take_ref.project,
                take_id: take_ref.take,
                generation: status.generation,
                status: status.status,
                phase: status.phase,
                progress: None,
                active_run_id: status.active_run_id,
                artifact_schema_version,
                stale_artifact_available: artifact.is_some(),
                error: status.failure,
            }
        }
        None => match artifact {
            Some(artifact) => TranscriptUpdatedPayload {
                project_id: take_ref.project,
                take_id: take_ref.take,
                // Schema v1 does not persist attempt generation in the artifact.
                // Zero means unknown; do not splice the allocation floor into this run.
                generation: 0,
                status: TranscriptStatus::Ok,
                phase: None,
                progress: None,
                active_run_id: None,
                artifact_schema_version: Some(artifact.schema_version),
                stale_artifact_available: false,
                error: None,
            },
            None => TranscriptUpdatedPayload {
                project_id: take_ref.project,
                take_id: take_ref.take,
                generation: 0,
                status: TranscriptStatus::None,
                phase: None,
                progress: None,
                active_run_id: None,
                artifact_schema_version: None,
                stale_artifact_available: false,
                error: None,
            },
        },
    }
}

fn load_payload(loaded: LoadedTranscriptArtifact) -> TranscriptLoadPayload {
    TranscriptLoadPayload {
        artifact: loaded.artifact,
        source: loaded.source,
        recovery_reason: loaded.recovery_reason,
    }
}

fn schedule_optional_action(
    app_handle: &AppHandle,
    coordinator: &Arc<TranscriptionCoordinator>,
    action: Option<JobAction>,
) {
    if let Some(action) = action {
        schedule_action(app_handle, coordinator, action);
    }
}

fn schedule_action(
    app_handle: &AppHandle,
    coordinator: &Arc<TranscriptionCoordinator>,
    action: JobAction,
) {
    let app_handle = app_handle.clone();
    let coordinator = Arc::downgrade(coordinator);
    tauri::async_runtime::spawn_blocking(move || match action {
        JobAction::Run(job) => run_worker(app_handle, coordinator, job),
        JobAction::Terminal(job, failure) => terminal_worker(app_handle, coordinator, job, failure),
    });
}

fn run_worker(
    app_handle: AppHandle,
    coordinator: Weak<TranscriptionCoordinator>,
    job: TranscriptionJob,
) {
    let Some(coordinator) = coordinator.upgrade() else {
        return;
    };
    let result = run_pipeline(
        &app_handle,
        &coordinator,
        &job,
        &SidecarEngine::new(coordinator.sidecar_path().to_path_buf()),
    );
    match result {
        Ok(outcome) => {
            if !outcome.warnings.is_empty() {
                tracing::warn!(
                    target: "retakeforge::transcription",
                    project_id = job.identity.project_id,
                    take_id = job.identity.take_id,
                    generation = job.identity.generation,
                    warning_count = outcome.warnings.len(),
                    "Transcript installed with advisory status warning"
                );
            }
            let sink = AppTranscriptEventSink(&app_handle);
            publish_success(&sink, &coordinator, &job);
        }
        Err(mut pipeline) => {
            if !pipeline.commit_claimed {
                if let Ok(Some(cancellation)) = coordinator.cancellation_failure(&job.identity) {
                    pipeline.failure = cancellation;
                }
            }
            publish_terminal_failure(&app_handle, &coordinator, &job, pipeline.failure);
        }
    }
    finish_and_promote(&app_handle, &coordinator, &job.identity);
}

fn terminal_worker(
    app_handle: AppHandle,
    coordinator: Weak<TranscriptionCoordinator>,
    job: TranscriptionJob,
    failure: TranscriptFailureSummary,
) {
    let Some(coordinator) = coordinator.upgrade() else {
        return;
    };
    publish_terminal_failure(&app_handle, &coordinator, &job, failure);
    finish_and_promote(&app_handle, &coordinator, &job.identity);
}

fn publish_success(
    sink: &dyn TranscriptEventSink,
    coordinator: &Arc<TranscriptionCoordinator>,
    job: &TranscriptionJob,
) {
    if let Ok(Some(payload)) = coordinator.set_success(&job.identity, TRANSCRIPT_SCHEMA_VERSION) {
        sink.emit(&payload);
    }
}

fn publish_terminal_failure(
    app_handle: &AppHandle,
    coordinator: &Arc<TranscriptionCoordinator>,
    job: &TranscriptionJob,
    failure: TranscriptFailureSummary,
) {
    let Ok(Some(payload)) = coordinator.set_failure(&job.identity, failure) else {
        return;
    };
    if write_owned_transcript_status(
        &job.frozen.project_dir,
        &job.identity.take_id.to_string(),
        &job.identity.take_ownership_id,
        &status_record(&job.identity.take_ownership_id, &payload),
    )
    .is_err()
    {
        tracing::warn!(
            target: "retakeforge::transcription",
            project_id = job.identity.project_id,
            take_id = job.identity.take_id,
            generation = job.identity.generation,
            "Could not persist advisory transcript failure status"
        );
    }
    emit_payload(app_handle, &payload);
}

fn finish_and_promote(
    app_handle: &AppHandle,
    coordinator: &Arc<TranscriptionCoordinator>,
    identity: &JobIdentity,
) {
    if let Ok(action) = coordinator.complete(identity) {
        schedule_optional_action(app_handle, coordinator, action);
    }
}

fn run_pipeline(
    app_handle: &AppHandle,
    coordinator: &Arc<TranscriptionCoordinator>,
    job: &TranscriptionJob,
    engine: &dyn TranscriptionEngine,
) -> Result<TranscriptInstallOutcome, PipelineFailure> {
    let state = app_handle.state::<AppState>();
    let sink = AppTranscriptEventSink(app_handle);
    run_pipeline_with(
        state.inner(),
        coordinator,
        job,
        engine,
        &sink,
        &verify_pinned_model,
        DecoderProgram::default(),
        DiskProbeProgram::default(),
    )
}

fn run_pipeline_with(
    state: &AppState,
    coordinator: &Arc<TranscriptionCoordinator>,
    job: &TranscriptionJob,
    engine: &dyn TranscriptionEngine,
    sink: &dyn TranscriptEventSink,
    verify_model: &dyn Fn(
        &Path,
        &super::extraction::CancelToken,
    ) -> Result<VerifiedModelInstallation, ModelImportError>,
    decoder: DecoderProgram,
    disk_probe: DiskProbeProgram,
) -> Result<TranscriptInstallOutcome, PipelineFailure> {
    publish_phase(
        sink,
        coordinator,
        job,
        TranscriptPhase::ResolvingMedia,
        None,
    );
    let lease = TranscriptionSessionLease::acquire(
        state,
        &state.capture_hold,
        &TRANSCRIPTION_GATE,
        job.cancel.clone(),
    )
    .map_err(|error| PipelineFailure::before_commit(map_extraction_failure(&error)))?;
    let model = verify_model(&state.data_dir, &job.cancel)
        .map_err(|error| PipelineFailure::before_commit(map_model_pipeline_failure(&error)))?;

    publish_phase(sink, coordinator, job, TranscriptPhase::DecodingAudio, None);
    let resolver = TakeMediaResolver::new(
        &state.project,
        &state.buffer,
        &state.spool,
        &state.archived_spools,
        &state.data_dir,
    );
    let temp_root = state.data_dir.join("transcription").join("tmp");
    let extracted = extract_take_audio_with_lease(
        ExtractionRequest {
            resolver: &resolver,
            take_ref: job.frozen.take_ref.clone(),
            media_generation: job.frozen.media_revision.media_generation,
            policy: state,
            registry: &state.capture_hold,
            gate: &TRANSCRIPTION_GATE,
            temp_root: &temp_root,
            cancel: job.cancel.clone(),
            decoder,
            media_backend: state.media_backend(),
            disk_probe,
        },
        &lease,
    )
    .map_err(|error| PipelineFailure::before_commit(map_extraction_failure(&error)))?;

    publish_phase(
        sink,
        coordinator,
        job,
        TranscriptPhase::Transcribing,
        Some(0.0),
    );
    let mut progress = |progress: super::engine::EngineProgress| {
        if progress.total_samples == 0 || progress.completed_owned_samples > progress.total_samples
        {
            return;
        }
        let fraction = progress.completed_owned_samples as f64 / progress.total_samples as f64;
        if fraction.is_finite() {
            publish_progress(sink, coordinator, job, fraction as f32);
        }
    };
    let output = transcribe_with_session(
        &lease,
        engine,
        EngineRequest::from_extracted(&job.identity.run_id, &extracted, &model),
        &mut progress,
    )
    .map_err(|error| PipelineFailure::before_commit(map_session_engine_failure(&error)))?;

    let artifact = build_artifact(job, &extracted, &output, model.artifact_provenance())
        .map_err(PipelineFailure::before_commit)?;
    validate_transcript_artifact(&artifact).map_err(|error| {
        tracing::warn!(
            target: "retakeforge::transcription",
            validation_error = %error,
            "Generated transcript evidence failed validation"
        );
        #[cfg(test)]
        eprintln!("generated transcript validation failure: {error}");
        PipelineFailure::before_commit(failure(
            "invalid-transcript-evidence",
            "The transcription result failed evidence validation.",
        ))
    })?;
    publish_phase(
        sink,
        coordinator,
        job,
        TranscriptPhase::WritingArtifact,
        None,
    );

    let mut commit_claimed = false;
    let install = install_owned_transcript_artifact_checked(
        &job.frozen.project_dir,
        &job.identity.take_id.to_string(),
        &job.identity.take_ownership_id,
        job.identity.generation,
        &artifact,
        |verified| {
            coordinator.claim_commit(&job.identity, || {
                lease
                    .validate(ExtractionStage::Finalize)
                    .map_err(|error| map_extraction_failure(&error))?;
                validate_current_identity(state, job, Some(verified))
            })?;
            commit_claimed = true;
            Ok::<(), ClaimCommitError>(())
        },
    );
    match install {
        Ok(outcome) => Ok(outcome),
        Err(CheckedTranscriptInstallError::Rejected(error)) => {
            Err(PipelineFailure::before_commit(map_claim_failure(error)))
        }
        Err(CheckedTranscriptInstallError::Storage(_)) if commit_claimed => {
            Err(PipelineFailure::after_claim(failure(
                "transcript-install-failed",
                "The transcript artifact could not be installed.",
            )))
        }
        Err(CheckedTranscriptInstallError::Storage(_)) => {
            Err(PipelineFailure::before_commit(failure(
                "transcript-storage-failed",
                "Transcript storage is unavailable.",
            )))
        }
    }
}

fn build_artifact(
    job: &TranscriptionJob,
    extracted: &ExtractedAudio,
    output: &EngineOutput,
    model: super::artifact::TranscriptModelProvenance,
) -> Result<TranscriptArtifact, TranscriptFailureSummary> {
    let (words, segments, text) = map_engine_words(&extracted.timing, &output.words)?;
    let evidence = extracted.artifact_evidence();
    let mut artifact = TranscriptArtifact {
        schema_version: TRANSCRIPT_SCHEMA_VERSION,
        run_id: job.identity.run_id.clone(),
        take_ownership_id: Some(job.identity.take_ownership_id.clone()),
        media_revision: evidence.media_revision().clone(),
        timing_table_digest: evidence.timing_table_digest(),
        normalized_audio: evidence.normalized_audio().clone(),
        timing_qualification: evidence.timing_qualification().clone(),
        language: TranscriptLanguage {
            requested: None,
            resolved: "en".into(),
            source: TranscriptLanguageSource::EngineDefault,
        },
        engine: TranscriptEngineProvenance {
            engine_id: "nvidia-parakeet-tdt-0.6b-v3".into(),
            adapter_version: output.adapter_version,
            runtime_name: output.runtime_name.clone(),
            runtime_version: output.runtime_version.clone(),
            runtime_revision: output.runtime_revision.clone(),
            word_time_unit_ms: 1,
            word_grouping_version: output.word_grouping_version,
            chunk_policy: None,
            confidence_method: output.confidence_method.clone(),
            precision_qualification: None,
            precision_edits_authorized: false,
        },
        model,
        generated_at: chrono::Utc::now().to_rfc3339(),
        status: TranscriptStatus::Ok,
        text,
        segments,
        words,
    };
    evidence.apply_to(&mut artifact);
    output.apply_provenance_to(&mut artifact.engine);
    Ok(artifact)
}

fn map_engine_words(
    timing: &crate::timeaxis::PcmTimingMap,
    engine_words: &[EngineWord],
) -> Result<(Vec<TranscriptWord>, Vec<TranscriptSegment>, String), TranscriptFailureSummary> {
    if engine_words.is_empty() {
        return Ok((Vec::new(), Vec::new(), String::new()));
    }
    let word_count = u32::try_from(engine_words.len()).map_err(|_| invalid_engine_evidence())?;
    let mut words = Vec::with_capacity(engine_words.len());
    let mut previous_sample_end = 0_u64;
    let mut previous_take_end: Option<TakeMs> = None;
    for (index, word) in engine_words.iter().enumerate() {
        if word.text.trim().is_empty()
            || word.start_sample >= word.end_sample
            || (index > 0 && word.start_sample < previous_sample_end)
            || word
                .confidence
                .is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value))
        {
            return Err(invalid_engine_evidence());
        }
        let start_ms = sample_to_pcm_ms(word.start_sample)
            .and_then(|at| timing.pcm_to_take_ms(at))
            .map_err(|_| invalid_engine_evidence())?;
        let end_ms = sample_to_pcm_ms(word.end_sample)
            .and_then(|at| timing.pcm_to_take_ms(at))
            .map_err(|_| invalid_engine_evidence())?;
        if start_ms >= end_ms || previous_take_end.is_some_and(|previous| start_ms < previous) {
            return Err(invalid_engine_evidence());
        }
        let id = u32::try_from(index).map_err(|_| invalid_engine_evidence())?;
        words.push(TranscriptWord {
            id: TranscriptWordId(id),
            segment_id: TranscriptSegmentId(0),
            start_ms,
            end_ms,
            text: word.text.clone(),
            confidence: word.confidence,
        });
        previous_sample_end = word.end_sample;
        previous_take_end = Some(end_ms);
    }
    let text = words
        .iter()
        .map(|word| word.text.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let segment = TranscriptSegment {
        id: TranscriptSegmentId(0),
        start_ms: words.first().expect("nonempty words").start_ms,
        end_ms: words.last().expect("nonempty words").end_ms,
        word_start: 0,
        word_end: word_count,
        text: text.clone(),
    };
    Ok((words, vec![segment], text))
}

fn sample_to_pcm_ms(sample: u64) -> Result<PcmMs, PcmMapError> {
    let value = u128::from(sample)
        .checked_mul(1000)
        .ok_or(PcmMapError::ConversionOverflow)?
        / 16_000_u128;
    u64::try_from(value)
        .map(PcmMs)
        .map_err(|_| PcmMapError::ConversionOverflow)
}

fn validate_current_identity(
    state: &AppState,
    job: &TranscriptionJob,
    verified_artifact: Option<&TranscriptArtifact>,
) -> Result<(), TranscriptFailureSummary> {
    if state.hold_active() {
        return Err(failure(
            "preempted",
            "Capture or Delay Loop started. Retry transcription manually.",
        ));
    }
    let context_sequence = state
        .project_lifecycle
        .stable_sequence()
        .map_err(|_| project_changed())?;
    let current_project_id = {
        let project = state.project.read().map_err(|_| project_changed())?;
        let current_owner = project
            .segments
            .iter()
            .find(|segment| segment.id == job.frozen.take_ref.segment)
            .and_then(|segment| {
                segment
                    .takes
                    .iter()
                    .find(|take| take.id == job.frozen.take_ref.take)
            })
            .and_then(|take| take.take_ownership_id.as_ref())
            .ok_or_else(project_changed)?;
        let owner_count = project
            .segments
            .iter()
            .flat_map(|segment| segment.takes.iter())
            .filter(|take| take.take_ownership_id.as_ref() == Some(current_owner))
            .count();
        if current_owner != &job.identity.take_ownership_id || owner_count != 1 {
            return Err(project_changed());
        }
        project.id
    };
    let current_dir = state
        .current_project_dir
        .lock()
        .map_err(|_| project_changed())?
        .clone();
    if current_project_id != job.identity.project_id
        || current_dir.as_ref() != Some(&job.frozen.project_dir)
        || !state.project_lifecycle.is_still_stable(context_sequence)
    {
        return Err(project_changed());
    }
    let resolver = TakeMediaResolver::new(
        &state.project,
        &state.buffer,
        &state.spool,
        &state.archived_spools,
        &state.data_dir,
    );
    let current = resolver
        .freeze_take_identity(&job.frozen.take_ref)
        .map_err(|_| project_changed())?;
    if current.revision != job.frozen.media_revision
        || current.source_id.map(|source| source.to_hex()).as_deref()
            != Some(job.frozen.media_source_id.as_str())
    {
        return Err(failure(
            "stale-media-revision",
            "The take media changed before transcription completed.",
        ));
    }
    if let Some(artifact) = verified_artifact {
        if artifact.run_id != job.identity.run_id
            || artifact.take_ownership_id.as_ref() != Some(&job.identity.take_ownership_id)
            || artifact.media_revision != job.frozen.media_revision
        {
            return Err(failure(
                "stale-transcript-attempt",
                "The transcript evidence no longer matches the current attempt.",
            ));
        }
    }
    if !state.project_lifecycle.is_still_stable(context_sequence) {
        return Err(project_changed());
    }
    Ok(())
}

fn publish_phase(
    sink: &dyn TranscriptEventSink,
    coordinator: &Arc<TranscriptionCoordinator>,
    job: &TranscriptionJob,
    phase: TranscriptPhase,
    progress: Option<f32>,
) {
    let Ok(Some(payload)) = coordinator.update_phase(&job.identity, phase, progress) else {
        return;
    };
    sink.emit(&payload);
}

fn publish_progress(
    sink: &dyn TranscriptEventSink,
    coordinator: &Arc<TranscriptionCoordinator>,
    job: &TranscriptionJob,
    progress: f32,
) {
    let Ok(Some(payload)) = coordinator.update_progress(&job.identity, progress) else {
        return;
    };
    sink.emit(&payload);
}

fn emit_payload(app_handle: &AppHandle, payload: &TranscriptUpdatedPayload) {
    let _ = app_handle.emit(TRANSCRIPT_EVENT, payload);
}

fn status_record(
    take_ownership_id: &TakeOwnershipId,
    payload: &TranscriptUpdatedPayload,
) -> TranscriptStatusRecord {
    TranscriptStatusRecord {
        take_ownership_id: Some(take_ownership_id.clone()),
        generation: payload.generation,
        status: payload.status,
        phase: payload.phase,
        failure: payload.error.clone(),
        active_run_id: payload.active_run_id.clone(),
        artifact_schema_version: payload.artifact_schema_version,
    }
}

pub fn preempt_for_capture(app_handle: &AppHandle, state: &AppState) {
    match state.transcription.preempt_for_hold() {
        Ok(actions) => {
            for action in actions {
                schedule_action(app_handle, &state.transcription, action);
            }
        }
        Err(_) => tracing::warn!(
            target: "retakeforge::transcription",
            "Transcript coordinator could not apply capture preemption"
        ),
    }
}

/// Wait for a scoped lifecycle fence outside Project/ring/spool/cache locks.
/// The returned barrier remains live across the caller's mutation and clears on drop.
pub async fn await_lifecycle_barrier(
    app_handle: &AppHandle,
    mut barrier: LifecycleBarrier,
) -> Result<LifecycleBarrier, String> {
    for action in barrier.take_actions() {
        let state = app_handle.state::<AppState>();
        schedule_action(app_handle, &state.transcription, action);
    }
    tauri::async_runtime::spawn_blocking(move || {
        barrier
            .wait()
            .map_err(|_| "transcript lifecycle fence failed".to_string())?;
        Ok(barrier)
    })
    .await
    .map_err(|_| "transcript lifecycle worker failed".to_string())?
}

pub async fn fence_lifecycle(
    app_handle: &AppHandle,
    scope: LifecycleScope,
) -> Result<LifecycleBarrier, String> {
    let state = app_handle.state::<AppState>();
    let barrier = state
        .transcription
        .begin_lifecycle(scope)
        .map_err(|_| "transcript lifecycle fence failed".to_string())?;
    drop(state);
    await_lifecycle_barrier(app_handle, barrier).await
}

pub async fn shutdown_and_wait(app_handle: &AppHandle) {
    let state = app_handle.state::<AppState>();
    let barrier = match state.transcription.begin_shutdown() {
        Ok(barrier) => barrier,
        Err(_) => {
            tracing::warn!(
                target: "retakeforge::transcription",
                "Transcript shutdown fence could not start"
            );
            return;
        }
    };
    drop(state);
    if await_lifecycle_barrier(app_handle, barrier).await.is_err() {
        tracing::warn!(
            target: "retakeforge::transcription",
            "Transcript workers did not report a clean shutdown"
        );
    }
}

pub fn recover_project_storage(project_dir: &Path) {
    match open_transcript_storage(project_dir, &[]) {
        Ok(report) => tracing::info!(
            target: "retakeforge::transcription",
            cleaned_temp_count = report.cleaned_temp_files.len(),
            interrupted_count = report.interrupted_take_ids.len(),
            warning_count = report.status_warnings.len(),
            "Transcript storage recovery completed"
        ),
        Err(_) => tracing::warn!(
            target: "retakeforge::transcription",
            "Transcript storage recovery could not complete"
        ),
    }
}

#[derive(Clone, Debug)]
struct ProjectContextSnapshot {
    project_id: ProjectId,
    project_dir: PathBuf,
    sequence: u64,
}

impl ProjectContextSnapshot {
    fn ensure_current(&self, state: &AppState) -> Result<(), TranscriptionCommandError> {
        if !state.project_lifecycle.is_still_stable(self.sequence) {
            return Err(project_command_error());
        }
        let current_id = state
            .project
            .read()
            .map_err(|_| project_command_error())?
            .id;
        let current_dir = state
            .current_project_dir
            .lock()
            .map_err(|_| project_command_error())?
            .clone();
        if current_id != self.project_id
            || current_dir.as_ref() != Some(&self.project_dir)
            || !state.project_lifecycle.is_still_stable(self.sequence)
        {
            return Err(project_command_error());
        }
        Ok(())
    }
}

fn current_project_context(
    state: &AppState,
    project_id: ProjectId,
) -> Result<ProjectContextSnapshot, TranscriptionCommandError> {
    let sequence = state
        .project_lifecycle
        .stable_sequence()
        .map_err(|_| project_command_error())?;
    let current_id = state
        .project
        .read()
        .map_err(|_| project_command_error())?
        .id;
    let project_dir = state
        .current_project_dir
        .lock()
        .map_err(|_| project_command_error())?
        .clone()
        .ok_or_else(project_command_error)?;
    let expected_dir = crate::project_commands::project_dir_for(&state.data_dir, project_id);
    let snapshot = ProjectContextSnapshot {
        project_id: current_id,
        project_dir,
        sequence,
    };
    if current_id != project_id || snapshot.project_dir != expected_dir {
        return Err(project_command_error());
    }
    snapshot.ensure_current(state)?;
    Ok(snapshot)
}

fn current_take_ownership(
    state: &AppState,
    take_ref: &TakeRef,
    expected_take_ownership_id: &TakeOwnershipId,
) -> Result<TakeOwnershipId, TranscriptionCommandError> {
    let project = state.project.read().map_err(|_| project_command_error())?;
    if project.id != take_ref.project {
        return Err(project_command_error());
    }
    let take = project
        .segments
        .iter()
        .find(|segment| segment.id == take_ref.segment)
        .and_then(|segment| segment.takes.iter().find(|take| take.id == take_ref.take))
        .ok_or_else(take_not_found_error)?;
    let owner = take
        .take_ownership_id
        .as_ref()
        .ok_or_else(take_ownership_unavailable_error)?;
    if owner != expected_take_ownership_id {
        return Err(stale_take_ownership_error());
    }
    let owner_count = project
        .segments
        .iter()
        .flat_map(|segment| segment.takes.iter())
        .filter(|take| take.take_ownership_id.as_ref() == Some(owner))
        .count();
    if owner_count != 1 {
        return Err(TranscriptionCommandError::new(
            "take-ownership-conflict",
            "The project contains conflicting take ownership identities.",
        ));
    }
    Ok(owner.clone())
}

fn ensure_persisted_take_ownership(
    context: &ProjectContextSnapshot,
    take_ref: &TakeRef,
    expected: &TakeOwnershipId,
) -> Result<(), TranscriptionCommandError> {
    let persisted = crate::storage::load_project(&context.project_dir)
        .map_err(|_| take_ownership_unpersisted_error())?;
    if persisted.id != take_ref.project {
        return Err(take_ownership_unpersisted_error());
    }
    let persisted_owner = persisted
        .segments
        .iter()
        .find(|segment| segment.id == take_ref.segment)
        .and_then(|segment| segment.takes.iter().find(|take| take.id == take_ref.take))
        .and_then(|take| take.take_ownership_id.as_ref());
    let owner_count = persisted
        .segments
        .iter()
        .flat_map(|segment| segment.takes.iter())
        .filter(|take| take.take_ownership_id.as_ref() == Some(expected))
        .count();
    if persisted_owner != Some(expected) || owner_count != 1 {
        return Err(take_ownership_unpersisted_error());
    }
    Ok(())
}

fn find_take_segment(
    state: &AppState,
    project_id: ProjectId,
    take_id: TakeId,
) -> Result<u64, TranscriptionCommandError> {
    let project = state.project.read().map_err(|_| project_command_error())?;
    if project.id != project_id {
        return Err(project_command_error());
    }
    let mut matches = project
        .segments
        .iter()
        .filter(|segment| segment.takes.iter().any(|take| take.id == take_id));
    let segment = matches.next().ok_or_else(take_not_found_error)?;
    if matches.next().is_some() {
        return Err(TranscriptionCommandError::new(
            "take-identity-conflict",
            "The numeric take identity is ambiguous in the open project.",
        ));
    }
    Ok(segment.id)
}

fn validate_loaded_project(
    loaded: Option<&LoadedTranscriptArtifact>,
    project_id: ProjectId,
) -> Result<(), TranscriptionCommandError> {
    let matches = loaded
        .is_none_or(|loaded| loaded.artifact.media_revision.project_id == project_id.to_string());
    if matches {
        Ok(())
    } else {
        Err(TranscriptionCommandError::new(
            "transcript-project-mismatch",
            "The stored transcript does not belong to the open project.",
        ))
    }
}

fn ensure_take_exists(
    state: &AppState,
    take_ref: &TakeRef,
) -> Result<(), TranscriptionCommandError> {
    let project = state.project.read().map_err(|_| project_command_error())?;
    let exists = project.id == take_ref.project
        && project.segments.iter().any(|segment| {
            segment.id == take_ref.segment
                && segment.takes.iter().any(|take| take.id == take_ref.take)
        });
    if exists {
        Ok(())
    } else {
        Err(take_not_found_error())
    }
}

fn runtime_availability(sidecar: &Path) -> RuntimeAvailability {
    #[cfg(not(feature = "native-transcription"))]
    {
        let _ = sidecar;
        RuntimeAvailability::NotBuilt
    }
    #[cfg(all(
        feature = "native-transcription",
        not(all(target_os = "linux", target_arch = "x86_64"))
    ))]
    {
        let _ = sidecar;
        RuntimeAvailability::UnsupportedRuntime
    }
    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    {
        if sidecar.is_file() {
            RuntimeAvailability::Available
        } else {
            RuntimeAvailability::SidecarMissing
        }
    }
}

fn ensure_runtime_available(sidecar: &Path) -> Result<(), TranscriptionCommandError> {
    match runtime_availability(sidecar) {
        RuntimeAvailability::Available => Ok(()),
        RuntimeAvailability::NotBuilt => Err(TranscriptionCommandError::new(
            "not-built",
            "This RetakeForge build does not include native transcription.",
        )),
        RuntimeAvailability::UnsupportedRuntime => Err(TranscriptionCommandError::new(
            "unsupported-runtime",
            "Native transcription is not supported on this runtime.",
        )),
        RuntimeAvailability::SidecarMissing => Err(TranscriptionCommandError::new(
            "sidecar-missing",
            "The packaged transcription runtime is missing.",
        )),
    }
}

fn model_status_from_result(
    runtime_status: RuntimeAvailability,
    result: Result<super::model_import::VerifiedModelInstallation, ModelImportError>,
) -> TranscriptionModelStatusPayload {
    let (model_status, error) = match result {
        Ok(_) => (InstalledModelStatus::Installed, None),
        Err(ModelImportError::NotInstalled) => (InstalledModelStatus::NotInstalled, None),
        Err(ModelImportError::Cancelled) => (
            InstalledModelStatus::Invalid,
            Some(failure("cancelled", "Model verification was cancelled.")),
        ),
        Err(_) => (
            InstalledModelStatus::Invalid,
            Some(failure(
                "invalid-model-installation",
                "The installed model does not match the pinned verified package.",
            )),
        ),
    };
    TranscriptionModelStatusPayload {
        runtime_status,
        model_status,
        attribution: pinned_model_attribution().into(),
        error,
    }
}

fn map_model_import_command_error(error: ModelImportError) -> TranscriptionCommandError {
    match error {
        ModelImportError::UnsupportedRuntime => TranscriptionCommandError::new(
            "unsupported-runtime",
            "Verified model import is not supported on this runtime.",
        ),
        ModelImportError::Cancelled => TranscriptionCommandError::new(
            "cancelled",
            "Model import was cancelled before activation.",
        ),
        ModelImportError::SourceSymlink | ModelImportError::SourceNotRegular => {
            TranscriptionCommandError::new(
                "invalid-model-source",
                "Choose the exact regular model file, not a link or directory.",
            )
        }
        ModelImportError::WrongSize { .. } | ModelImportError::WrongDigest => {
            TranscriptionCommandError::new(
                "model-mismatch",
                "The selected file does not match the pinned model identity.",
            )
        }
        ModelImportError::DiskPreflight(_) => TranscriptionCommandError::new(
            "disk-space-unavailable",
            "Model storage does not have verified sufficient free space.",
        ),
        ModelImportError::DurabilityUncertain(_) => TranscriptionCommandError::new(
            "model-activation-uncertain",
            "Model activation could not be confirmed durably.",
        ),
        _ => TranscriptionCommandError::new(
            "model-import-failed",
            "The model could not be imported into verified storage.",
        ),
    }
}

fn map_coordinator_command_error(error: CoordinatorError) -> TranscriptionCommandError {
    match error {
        CoordinatorError::Capacity => TranscriptionCommandError::new(
            "transcription-capacity",
            "One transcription is active and one is pending. Try again later.",
        ),
        CoordinatorError::DuplicateTarget => TranscriptionCommandError::new(
            "transcription-already-requested",
            "This take already has an active or pending transcription request.",
        ),
        CoordinatorError::LifecycleBlocked => TranscriptionCommandError::new(
            "project-changing",
            "The project is changing. Try transcription again afterward.",
        ),
        CoordinatorError::ShuttingDown => {
            TranscriptionCommandError::new("shutting-down", "RetakeForge is shutting down.")
        }
        CoordinatorError::GenerationOverflow => TranscriptionCommandError::new(
            "generation-overflow",
            "No further transcript attempt generation can be allocated for this take.",
        ),
        CoordinatorError::RunIdUnavailable => TranscriptionCommandError::new(
            "run-id-unavailable",
            "A fresh transcript run identity could not be created.",
        ),
        CoordinatorError::StaleAttempt => TranscriptionCommandError::new(
            "stale-transcript-attempt",
            "That transcript attempt is no longer current.",
        ),
        CoordinatorError::NoMatchingAttempt => TranscriptionCommandError::new(
            "transcript-attempt-not-found",
            "No matching transcript attempt is active or pending.",
        ),
        CoordinatorError::CommitClaimed => TranscriptionCommandError::new(
            "commit-already-claimed",
            "The transcript is already being installed and can no longer be cancelled.",
        ),
        CoordinatorError::ModelOperationBusy => TranscriptionCommandError::new(
            "model-operation-busy",
            "Another model verification or import operation is active.",
        ),
        CoordinatorError::LockPoisoned | CoordinatorError::FenceOverflow => {
            TranscriptionCommandError::new(
                "transcription-unavailable",
                "The transcription coordinator is unavailable.",
            )
        }
    }
}

fn map_claim_command_error(error: ClaimCommitError) -> TranscriptionCommandError {
    match error {
        ClaimCommitError::Coordinator(error) => map_coordinator_command_error(error),
        ClaimCommitError::NotCurrent => {
            map_coordinator_command_error(CoordinatorError::StaleAttempt)
        }
        ClaimCommitError::Cancelled(cause) => {
            let failure = cause.failure();
            TranscriptionCommandError {
                code: failure.code,
                message: failure.message,
            }
        }
        ClaimCommitError::Validation(failure) => TranscriptionCommandError {
            code: failure.code,
            message: failure.message,
        },
    }
}

fn map_claim_failure(error: ClaimCommitError) -> TranscriptFailureSummary {
    match error {
        ClaimCommitError::Coordinator(_) | ClaimCommitError::NotCurrent => failure(
            "stale-transcript-attempt",
            "The transcript attempt is no longer current.",
        ),
        ClaimCommitError::Cancelled(cause) => cause.failure(),
        ClaimCommitError::Validation(failure) => failure,
    }
}

fn map_take_start_error(error: crate::take_media::TakeMediaError) -> TranscriptionCommandError {
    match error {
        crate::take_media::TakeMediaError::RecordingTake { .. } => TranscriptionCommandError::new(
            "recording-take",
            "A recording take cannot be transcribed, even while capture is paused.",
        ),
        crate::take_media::TakeMediaError::MissingProject { .. }
        | crate::take_media::TakeMediaError::MissingSegment { .. }
        | crate::take_media::TakeMediaError::MissingTake { .. }
        | crate::take_media::TakeMediaError::MissingTakeInProject { .. } => {
            TranscriptionCommandError::new(
                "take-not-found",
                "The selected take is not available in the open project.",
            )
        }
        _ => TranscriptionCommandError::new(
            "unavailable-media",
            "The selected take does not have transcribable frozen media evidence.",
        ),
    }
}

fn map_extraction_failure(error: &ExtractionError) -> TranscriptFailureSummary {
    match error {
        ExtractionError::Cancelled { .. } => failure("cancelled", "Transcription was cancelled."),
        ExtractionError::Held | ExtractionError::Preempted { .. } => failure(
            "preempted",
            "Capture or Delay Loop started. Retry transcription manually.",
        ),
        ExtractionError::Busy => failure(
            "transcription-capacity",
            "The capture-safe transcription worker is busy.",
        ),
        ExtractionError::TakeMedia(_) => failure(
            "unavailable-media",
            "The take media is no longer available or no longer matches its frozen revision.",
        ),
        ExtractionError::InsufficientDisk { .. } => failure(
            "insufficient-disk-space",
            "There is not enough verified free space to extract transcript audio.",
        ),
        ExtractionError::DiskSpaceUnknown(_) => failure(
            "disk-space-unavailable",
            "Free space could not be verified for transcript extraction.",
        ),
        _ => failure(
            "audio-extraction-failed",
            "The take audio could not be prepared for transcription.",
        ),
    }
}

fn map_model_pipeline_failure(error: &ModelImportError) -> TranscriptFailureSummary {
    match error {
        ModelImportError::NotInstalled => failure(
            "model-not-installed",
            "Import the pinned local model before transcribing.",
        ),
        ModelImportError::Cancelled => failure("cancelled", "Transcription was cancelled."),
        ModelImportError::UnsupportedRuntime => failure(
            "unsupported-runtime",
            "Native transcription is not supported on this runtime.",
        ),
        _ => failure(
            "invalid-model-installation",
            "The installed model does not match the pinned verified package.",
        ),
    }
}

fn map_session_engine_failure(error: &SessionEngineError) -> TranscriptFailureSummary {
    match error {
        SessionEngineError::Session(error) => map_extraction_failure(error),
        SessionEngineError::Engine(error) => match error {
            EngineError::NotBuilt => failure(
                "not-built",
                "This RetakeForge build does not include native transcription.",
            ),
            EngineError::UnsupportedRuntime => failure(
                "unsupported-runtime",
                "Native transcription is not supported on this runtime.",
            ),
            EngineError::ModelMissing | EngineError::InvalidModel(_) => failure(
                "invalid-model-installation",
                "The verified model became unavailable before inference.",
            ),
            EngineError::Cancelled => failure("cancelled", "Transcription was cancelled."),
            EngineError::Timeout => failure(
                "transcription-timeout",
                "Native transcription exceeded its bounded deadline.",
            ),
            EngineError::ResourceLimit(_) => failure(
                "transcription-resource-limit",
                "Native transcription exceeded its resource limit.",
            ),
            _ => failure(
                "native-transcription-failed",
                "The native transcription runtime did not return valid evidence.",
            ),
        },
    }
}

fn invalid_engine_evidence() -> TranscriptFailureSummary {
    failure(
        "invalid-engine-evidence",
        "The native transcription runtime returned malformed word timing evidence.",
    )
}

fn failure(code: &str, message: &str) -> TranscriptFailureSummary {
    TranscriptFailureSummary {
        code: code.into(),
        message: message.into(),
    }
}

fn project_changed() -> TranscriptFailureSummary {
    failure(
        "project-changed",
        "The project or take changed before transcription completed.",
    )
}

fn project_command_error() -> TranscriptionCommandError {
    TranscriptionCommandError::new(
        "project-not-current",
        "The requested project is not the open stored project.",
    )
}

fn take_not_found_error() -> TranscriptionCommandError {
    TranscriptionCommandError::new(
        "take-not-found",
        "The selected take is not available in the open project.",
    )
}

fn take_ownership_unavailable_error() -> TranscriptionCommandError {
    TranscriptionCommandError::new(
        "take-ownership-unavailable",
        "This take has no durably established transcript ownership identity.",
    )
}

fn take_ownership_unpersisted_error() -> TranscriptionCommandError {
    TranscriptionCommandError::new(
        "take-ownership-unpersisted",
        "The take ownership identity has not been confirmed in durable project storage.",
    )
}

fn stale_take_ownership_error() -> TranscriptionCommandError {
    TranscriptionCommandError::new(
        "stale-take-ownership",
        "The selected take was replaced. Refresh the project before retrying.",
    )
}

fn storage_command_error() -> TranscriptionCommandError {
    TranscriptionCommandError::new(
        "transcript-storage-unavailable",
        "Transcript storage could not be read or updated safely.",
    )
}

fn worker_join_error() -> TranscriptionCommandError {
    TranscriptionCommandError::new(
        "transcription-worker-failed",
        "The transcription worker did not complete normally.",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::{CodecEpoch, GopBuffer, SourceId};
    use crate::spool::GopSpool;
    use crate::timeaxis::{
        build_take_time_map, DurationMs, GopPcmSpan, RawCoverage, ResolvedGopTiming, Seq,
        StreamPts, TakeMediaRevision, TimingQualification, TimingQualificationKind,
    };
    use crate::transcription::artifact::{
        NormalizedAudioRevision, TranscriptModelProvenance, TranscriptPolicyIdentity,
    };
    use crate::transcription::engine::{EngineChunkPolicyIdentity, EngineProgress};
    use crate::transcription::process::{observe_qualification_child, QualificationChildLifecycle};
    use crate::types::{BufferRange, Segment, Take, TakeOwnershipId, TakeState};
    use crate::video::{Gop, MediaFrame};
    use sha2::{Digest, Sha256};
    use std::collections::BTreeSet;
    use std::ffi::{OsStr, OsString};
    use std::fs::{self, File, OpenOptions};
    use std::io::{Read, Write};
    #[cfg(unix)]
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<TranscriptUpdatedPayload>>,
    }

    impl TranscriptEventSink for RecordingSink {
        fn emit(&self, payload: &TranscriptUpdatedPayload) {
            self.events.lock().unwrap().push(payload.clone());
        }
    }

    struct PreemptingSink {
        coordinator: Arc<TranscriptionCoordinator>,
        events: Mutex<Vec<TranscriptUpdatedPayload>>,
    }

    impl TranscriptEventSink for PreemptingSink {
        fn emit(&self, payload: &TranscriptUpdatedPayload) {
            self.events.lock().unwrap().push(payload.clone());
            self.coordinator.preempt_for_hold().unwrap();
        }
    }

    struct FakeEngine {
        expected_samples: u64,
    }

    impl TranscriptionEngine for FakeEngine {
        fn transcribe(
            &self,
            request: EngineRequest<'_>,
            cancel: &super::super::extraction::CancelToken,
            progress: &mut dyn FnMut(EngineProgress),
        ) -> Result<EngineOutput, EngineError> {
            assert!(!cancel.is_cancelled());
            assert_eq!(request.normalized_audio.sample_count, self.expected_samples);
            assert_eq!(
                fs::metadata(request.pcm_path).unwrap().len(),
                self.expected_samples * 2
            );
            progress(EngineProgress {
                completed_owned_samples: self.expected_samples / 2,
                total_samples: self.expected_samples,
            });
            Ok(EngineOutput {
                words: vec![
                    EngineWord {
                        start_sample: 1_600,
                        end_sample: 3_200,
                        text: "hello".into(),
                        confidence: Some(0.9),
                    },
                    EngineWord {
                        start_sample: 4_800,
                        end_sample: 8_000,
                        text: "world".into(),
                        confidence: Some(0.8),
                    },
                ],
                seams: vec![],
                runtime_name: "fake-runtime".into(),
                runtime_version: "1.0".into(),
                runtime_revision: "fixture".into(),
                adapter_version: 7,
                word_grouping_version: 2,
                chunk_policy: EngineChunkPolicyIdentity {
                    id: "parakeet-whole-word-hypothesis-v2".into(),
                    version: 2,
                },
                confidence_method: "fixture-confidence-v1".into(),
            })
        }
    }

    fn test_script(path: &Path, body: &str, executable: bool) {
        fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
        let mode = if executable { 0o700 } else { 0o600 };
        #[cfg(unix)]
        fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(mode)).unwrap();
        #[cfg(not(unix))]
        let _ = mode;
    }

    fn install_command_project(
        app: &AppState,
        current_owner: Option<TakeOwnershipId>,
        persisted_owner: Option<TakeOwnershipId>,
    ) -> (TakeRef, PathBuf) {
        let take_ref = TakeRef {
            project: 1,
            segment: 10,
            take: 20,
        };
        let mut project = crate::project_commands::empty_project();
        project.id = take_ref.project;
        project.name = "Ownership fixture".into();
        project.segments = vec![Segment {
            id: take_ref.segment,
            label: None,
            takes: vec![Take {
                id: take_ref.take,
                segment_id: take_ref.segment,
                state: TakeState::Active,
                duration_ms: 1_000,
                buffer_range: BufferRange {
                    first_gop_index: 1,
                    last_gop_index: 1,
                    start_timestamp_ms: 0,
                    end_timestamp_ms: 1_000,
                },
                markers: vec![],
                notes: vec![],
                tags: vec![],
                moved_from: None,
                recorded_at: "2026-09-07T00:00:00Z".into(),
                modified_at: "2026-09-07T00:00:00Z".into(),
                press_started_ms: None,
                press_ended_ms: None,
                discarded_running: false,
                media_source_id: None,
                media_generation: None,
                take_ownership_id: current_owner,
            }],
            notes: vec![],
            tags: vec![],
            order: 1,
            created_at: "2026-09-07T00:00:00Z".into(),
            modified_at: "2026-09-07T00:00:00Z".into(),
        }];
        let project_dir = crate::project_commands::project_dir_for(&app.data_dir, take_ref.project);
        let mut persisted = project.clone();
        persisted.segments[0].takes[0].take_ownership_id = persisted_owner;
        crate::storage::save_project(&project_dir, &persisted).unwrap();
        *app.project.write().unwrap() = project;
        *app.current_project_dir.lock().unwrap() = Some(project_dir.clone());
        (take_ref, project_dir)
    }

    fn status_artifact(run_id: &str) -> TranscriptArtifact {
        TranscriptArtifact {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            run_id: EvidenceRunId(run_id.into()),
            take_ownership_id: None,
            media_revision: TakeMediaRevision {
                project_id: "1".into(),
                take_id: "2".into(),
                media_generation: 3,
                first_seq: Seq(10),
                last_seq: Seq(10),
                gop_count: 1,
                duration_ms: DurationMs(1000),
            },
            timing_table_digest: 1,
            normalized_audio: NormalizedAudioRevision {
                sample_rate_hz: 16_000,
                channels: 1,
                sample_format: "s16le".into(),
                sample_count: 16_000,
                pcm_sha256: "a".repeat(64),
            },
            timing_qualification: TimingQualification::current_approximate_navigation(16_000)
                .unwrap(),
            language: TranscriptLanguage {
                requested: None,
                resolved: "en".into(),
                source: TranscriptLanguageSource::EngineDefault,
            },
            engine: TranscriptEngineProvenance {
                engine_id: "fake".into(),
                adapter_version: 1,
                runtime_name: "fake".into(),
                runtime_version: "1".into(),
                runtime_revision: "fixture".into(),
                word_time_unit_ms: 1,
                word_grouping_version: 1,
                chunk_policy: Some(TranscriptPolicyIdentity {
                    id: "fixture".into(),
                    version: 1,
                }),
                confidence_method: "fixture".into(),
                precision_qualification: None,
                precision_edits_authorized: false,
            },
            model: TranscriptModelProvenance {
                model_id: "fixture".into(),
                artifact_name: "fixture.bin".into(),
                format: "fixture".into(),
                quantization: "none".into(),
                byte_length: 1,
                sha256: "b".repeat(64),
                source_revision: "fixture".into(),
                license: "fixture".into(),
            },
            generated_at: "2026-09-07T00:00:00Z".into(),
            status: TranscriptStatus::Ok,
            text: String::new(),
            segments: vec![],
            words: vec![],
        }
    }

    fn loaded_status_artifact(run_id: &str) -> LoadedTranscriptArtifact {
        LoadedTranscriptArtifact {
            artifact: status_artifact(run_id),
            source: TranscriptArtifactSource::Active,
            recovery_reason: None,
        }
    }

    fn timing_map() -> crate::timeaxis::PcmTimingMap {
        let revision = TakeMediaRevision {
            project_id: "1".into(),
            take_id: "2".into(),
            media_generation: 3,
            first_seq: Seq(10),
            last_seq: Seq(10),
            gop_count: 1,
            duration_ms: DurationMs(1000),
        };
        let take = build_take_time_map(
            revision,
            vec![ResolvedGopTiming {
                seq: Seq(10),
                stream_start: StreamPts(50_000),
                duration: DurationMs(1000),
                raw_coverage: Some(RawCoverage {
                    first: StreamPts(50_000),
                    last: StreamPts(51_000),
                }),
            }],
        )
        .unwrap();
        crate::timeaxis::PcmTimingMap::build(
            &take,
            vec![GopPcmSpan {
                seq: Seq(10),
                pcm_start_sample: 0,
                pcm_sample_count: 16_000,
            }],
            16_000,
            DurationMs(0),
            TimingQualification::current_approximate_navigation(16_000).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn initial_event_sink_can_reenter_without_overtaking_terminal_publication() {
        let coordinator = Arc::new(TranscriptionCoordinator::new(PathBuf::from("fixture")));
        let admission = coordinator
            .reserve(
                FrozenTake {
                    take_ref: TakeRef {
                        project: 1,
                        segment: 1,
                        take: 2,
                    },
                    take_ownership_id: TakeOwnershipId::fixture(2),
                    project_dir: PathBuf::from("project-1"),
                    media_revision: TakeMediaRevision {
                        project_id: "1".into(),
                        take_id: "2".into(),
                        media_generation: 1,
                        first_seq: Seq(1),
                        last_seq: Seq(1),
                        gop_count: 1,
                        duration_ms: DurationMs(1000),
                    },
                    media_source_id: "00".repeat(16),
                },
                0,
                None,
            )
            .unwrap();
        coordinator
            .finish_admission(&admission.job.identity, true)
            .unwrap();
        let payload = coordinator
            .begin_initial_publication(&admission.job.identity)
            .unwrap()
            .unwrap();
        let sink = PreemptingSink {
            coordinator: Arc::clone(&coordinator),
            events: Mutex::new(vec![]),
        };
        sink.emit(&payload);
        let publication = coordinator
            .finish_initial_publication(&admission.job.identity)
            .unwrap();
        assert_eq!(sink.events.lock().unwrap().len(), 1);
        assert_eq!(publication.payload.status, TranscriptStatus::Failed);
        assert!(matches!(
            publication.action,
            Some(JobAction::Terminal(_, _))
        ));
    }

    #[test]
    fn stale_expected_owner_cannot_reserve_publish_or_write_status() {
        let data_dir = std::env::temp_dir().join(format!(
            "rf-b5-stale-owner-{}",
            TakeOwnershipId::fixture(0xa01).as_str()
        ));
        let _ = fs::remove_dir_all(&data_dir);
        let app = AppState::new(data_dir.clone());
        let current_owner = TakeOwnershipId::fixture(0xa02);
        let stale_owner = TakeOwnershipId::fixture(0xa01);
        let (take_ref, project_dir) = install_command_project(
            &app,
            Some(current_owner.clone()),
            Some(current_owner.clone()),
        );
        let sink = RecordingSink::default();

        let failure = admit_transcription(&app, take_ref, &stale_owner, &sink).unwrap_err();

        assert_eq!(failure.error.code, "stale-take-ownership");
        assert!(failure.action.is_none());
        assert!(sink.events.lock().unwrap().is_empty());
        assert_eq!(
            app.transcription.generation_floor(&current_owner).unwrap(),
            0
        );
        let paths =
            super::super::storage::owned_transcript_paths(&project_dir, "20", &current_owner)
                .unwrap();
        assert!(!paths.status.exists());
        let _ = fs::remove_dir_all(data_dir);
    }

    #[test]
    fn unpersisted_owner_cannot_reserve_publish_or_write_status() {
        let data_dir = std::env::temp_dir().join(format!(
            "rf-b5-unpersisted-owner-{}",
            TakeOwnershipId::fixture(0xb01).as_str()
        ));
        let _ = fs::remove_dir_all(&data_dir);
        let app = AppState::new(data_dir.clone());
        let current_owner = TakeOwnershipId::fixture(0xb01);
        let (take_ref, project_dir) =
            install_command_project(&app, Some(current_owner.clone()), None);
        let sink = RecordingSink::default();

        let failure = admit_transcription(&app, take_ref, &current_owner, &sink).unwrap_err();

        assert_eq!(failure.error.code, "take-ownership-unpersisted");
        assert!(failure.action.is_none());
        assert!(sink.events.lock().unwrap().is_empty());
        assert_eq!(
            app.transcription.generation_floor(&current_owner).unwrap(),
            0
        );
        let paths =
            super::super::storage::owned_transcript_paths(&project_dir, "20", &current_owner)
                .unwrap();
        assert!(!paths.status.exists());
        let _ = fs::remove_dir_all(data_dir);
    }

    #[test]
    fn sample_conversion_is_checked_and_floored_once() {
        assert_eq!(sample_to_pcm_ms(0).unwrap(), PcmMs(0));
        assert_eq!(sample_to_pcm_ms(15).unwrap(), PcmMs(0));
        assert_eq!(sample_to_pcm_ms(16).unwrap(), PcmMs(1));
        assert!(sample_to_pcm_ms(u64::MAX).is_ok());
    }

    #[test]
    fn empty_engine_words_are_a_valid_no_speech_projection() {
        let (words, segments, text) = map_engine_words(&timing_map(), &[]).unwrap();
        assert!(words.is_empty());
        assert!(segments.is_empty());
        assert!(text.is_empty());
    }

    #[test]
    fn words_map_piecewise_with_deterministic_evidence_local_ids() {
        let (words, segments, text) = map_engine_words(
            &timing_map(),
            &[
                EngineWord {
                    start_sample: 1_600,
                    end_sample: 3_200,
                    text: "hello".into(),
                    confidence: Some(0.9),
                },
                EngineWord {
                    start_sample: 4_000,
                    end_sample: 8_000,
                    text: "world".into(),
                    confidence: None,
                },
            ],
        )
        .unwrap();
        assert_eq!(words[0].id, TranscriptWordId(0));
        assert_eq!(words[1].id, TranscriptWordId(1));
        assert_eq!(words[0].start_ms, TakeMs(100));
        assert_eq!(words[1].end_ms, TakeMs(500));
        assert_eq!(segments[0].word_start, 0);
        assert_eq!(segments[0].word_end, 2);
        assert_eq!(text, "hello world");
    }

    #[test]
    fn malformed_reordered_or_collapsed_words_fail_closed() {
        let timing = timing_map();
        for words in [
            vec![EngineWord {
                start_sample: 100,
                end_sample: 100,
                text: "bad".into(),
                confidence: None,
            }],
            vec![
                EngineWord {
                    start_sample: 100,
                    end_sample: 200,
                    text: "a".into(),
                    confidence: None,
                },
                EngineWord {
                    start_sample: 150,
                    end_sample: 300,
                    text: "b".into(),
                    confidence: None,
                },
            ],
            vec![EngineWord {
                start_sample: 1,
                end_sample: 15,
                text: "collapsed".into(),
                confidence: None,
            }],
        ] {
            assert_eq!(
                map_engine_words(&timing, &words).unwrap_err().code,
                "invalid-engine-evidence"
            );
        }
    }

    #[test]
    fn progress_is_scalar_and_rejects_meaningless_denominators() {
        let fraction = 8_000_f64 / 16_000_f64;
        assert_eq!(fraction as f32, 0.5);
        assert!(!((0_f64 / 0_f64).is_finite()));
    }

    #[cfg(unix)]
    #[test]
    fn injected_command_pipeline_installs_and_reloads_deterministic_evidence() {
        let unique = crate::buffer::SourceId::mint().unwrap().to_hex();
        let data_dir = std::env::temp_dir().join(format!("rf-b5-pipeline-{unique}"));
        let _ = fs::remove_dir_all(&data_dir);
        let app = crate::AppState::new(data_dir.clone());
        let opened = crate::project_commands::create_project_impl(&app, "Pipeline").unwrap();
        assert_eq!(opened.id, 1);

        app.buffer
            .set_avc_sequence_header(vec![0x01, 0x64, 0x00, 0x1f]);
        app.buffer
            .set_aac_sequence_header(vec![0xAF, 0x00, 0x11, 0x88]);
        let mut gop = Gop::new(Duration::ZERO, Duration::ZERO, Duration::from_millis(2_000));
        gop.frames.push(MediaFrame {
            data: vec![0x17, 0x01, 0x00, 0x00, 0x00],
            timestamp_ms: 0,
            is_video: true,
        });
        for index in 0..94_u64 {
            gop.frames.push(MediaFrame {
                data: vec![0xAF, 0x01, 0x21, index as u8, 0x00, 0x5A],
                timestamp_ms: (index * 1024 * 1000 / 48_000) as u32,
                is_video: false,
            });
        }
        gop.frames.sort_by_key(|frame| frame.timestamp_ms);
        let row = app.buffer.push_next(gop);
        let source_id = app.buffer.source_id().to_hex();
        let take_ref = TakeRef {
            project: 1,
            segment: 10,
            take: 20,
        };
        let take_ownership_id = TakeOwnershipId::fixture(20);
        let mut project = crate::project_commands::empty_project();
        project.id = 1;
        project.name = "Pipeline".into();
        project.segments = vec![Segment {
            id: 10,
            label: None,
            takes: vec![Take {
                id: 20,
                segment_id: 10,
                state: TakeState::Active,
                duration_ms: 2_000,
                buffer_range: BufferRange {
                    first_gop_index: row.seq,
                    last_gop_index: row.seq,
                    start_timestamp_ms: 0,
                    end_timestamp_ms: 2_000,
                },
                markers: vec![],
                notes: vec![],
                tags: vec![],
                moved_from: None,
                recorded_at: "2026-09-07T00:00:00Z".into(),
                modified_at: "2026-09-07T00:00:00Z".into(),
                press_started_ms: None,
                press_ended_ms: None,
                discarded_running: false,
                media_source_id: Some(source_id),
                media_generation: Some(3),
                take_ownership_id: Some(take_ownership_id.clone()),
            }],
            notes: vec![],
            tags: vec![],
            order: 0,
            created_at: "2026-09-07T00:00:00Z".into(),
            modified_at: "2026-09-07T00:00:00Z".into(),
        }];
        *app.project.write().unwrap() = project.clone();
        let project_dir = crate::project_commands::project_dir_for(&data_dir, 1);
        crate::storage::save_project(&project_dir, &project).unwrap();

        let sink = RecordingSink::default();
        let publication =
            admit_transcription(&app, take_ref.clone(), &take_ownership_id, &sink).unwrap();
        assert_eq!(publication.payload.phase, Some(TranscriptPhase::Queued));
        let job = match publication.action.unwrap() {
            JobAction::Run(job) => job,
            JobAction::Terminal(_, failure) => panic!("unexpected terminal: {failure:?}"),
        };

        let expected_samples = 94_u64 * 1024 * 16_000 / 48_000;
        let decoder_path = data_dir.join("fake-decoder.sh");
        test_script(
            &decoder_path,
            &format!(
                "dd if=/dev/zero bs={} count=1 2>/dev/null",
                expected_samples * 2
            ),
            true,
        );
        let probe_path = data_dir.join("fake-df.sh");
        test_script(
            &probe_path,
            "printf 'Filesystem 1024-blocks Used Available Capacity Mounted on\\n/dev/fake 999999999 1 999999998 1%% /\\n'",
            false,
        );
        let disk_probe = DiskProbeProgram {
            program: PathBuf::from("/bin/sh"),
            prefix_args: vec![OsString::from(probe_path)],
        };
        let model_path = data_dir.join("fixture-model.bin");
        let verify_model = move |_: &Path, _: &super::super::extraction::CancelToken| {
            Ok(VerifiedModelInstallation::fixture(model_path.clone()))
        };
        let outcome = run_pipeline_with(
            &app,
            &app.transcription,
            &job,
            &FakeEngine { expected_samples },
            &sink,
            &verify_model,
            DecoderProgram {
                program: decoder_path,
            },
            disk_probe,
        )
        .unwrap();
        assert!(outcome.warnings.is_empty());
        publish_success(&sink, &app.transcription, &job);
        assert!(app.transcription.complete(&job.identity).unwrap().is_none());

        let in_memory_status = app
            .transcription
            .current_payload(&take_ownership_id)
            .unwrap()
            .unwrap();
        assert_eq!(in_memory_status.status, TranscriptStatus::Ok);
        assert_eq!(in_memory_status.generation, job.identity.generation);
        assert_eq!(
            in_memory_status.active_run_id,
            Some(job.identity.run_id.clone())
        );

        let durable_status =
            read_owned_transcript_status(&project_dir, "20", &take_ownership_id).unwrap();
        let loaded =
            load_optional_owned_transcript_artifact(&project_dir, "20", &take_ownership_id)
                .unwrap()
                .unwrap();
        let reloaded_status = derive_status_payload(take_ref.clone(), durable_status, Some(loaded));
        assert_eq!(reloaded_status.status, TranscriptStatus::Ok);
        assert_eq!(reloaded_status.generation, job.identity.generation);
        let reloaded = super::super::storage::load_owned_transcript_artifact(
            &project_dir,
            "20",
            &take_ownership_id,
        )
        .unwrap();
        assert_eq!(reloaded.artifact.text, "hello world");
        assert_eq!(reloaded.artifact.words.len(), 2);
        assert_eq!(reloaded.artifact.engine.runtime_name, "fake-runtime");
        assert_eq!(reloaded.artifact.media_revision, job.frozen.media_revision);

        // Undo gives the Take one group more. Its words are not the words of this footage any more, and
        // Redo makes them right again.
        let now = || status_sync(&app, take_ref.clone(), &take_ownership_id).unwrap();
        assert_eq!(now().status, TranscriptStatus::Ok);
        let last = |by: fn(u64) -> u64| {
            let mut project = app.project.write().unwrap();
            let range = &mut project.segments[0].takes[0].buffer_range;
            range.last_gop_index = by(range.last_gop_index);
        };
        last(|seq| seq + 1);
        assert_eq!(now().status, TranscriptStatus::None);
        assert!(now().stale_artifact_available);
        last(|seq| seq - 1);
        assert_eq!(now().status, TranscriptStatus::Ok);

        let events = sink.events.lock().unwrap();
        assert_eq!(events.first().unwrap().phase, Some(TranscriptPhase::Queued));
        assert_eq!(events.last().unwrap().status, TranscriptStatus::Ok);
        for phase in [
            TranscriptPhase::ResolvingMedia,
            TranscriptPhase::DecodingAudio,
            TranscriptPhase::Transcribing,
            TranscriptPhase::WritingArtifact,
        ] {
            assert!(events.iter().any(|event| event.phase == Some(phase)));
        }
        assert!(events.iter().any(|event| event
            .progress
            .is_some_and(|value| value > 0.49 && value < 0.51)));
        drop(events);
        let _ = fs::remove_dir_all(data_dir);
    }

    #[test]
    fn coincident_take_id_cannot_cross_project_artifact_authority() {
        let loaded = loaded_status_artifact("run-a");
        assert!(validate_loaded_project(Some(&loaded), 1).is_ok());
        let error = validate_loaded_project(Some(&loaded), 2).unwrap_err();
        assert_eq!(error.code, "transcript-project-mismatch");
    }

    #[test]
    fn durable_status_identity_is_never_spliced_with_an_allocation_floor() {
        let payload = derive_status_payload(
            TakeRef {
                project: 1,
                segment: 1,
                take: 2,
            },
            Some(TranscriptStatusRecord {
                take_ownership_id: None,
                generation: 4,
                status: TranscriptStatus::Ok,
                phase: None,
                failure: None,
                active_run_id: Some(EvidenceRunId("run-a".into())),
                artifact_schema_version: Some(TRANSCRIPT_SCHEMA_VERSION),
            }),
            None,
        );
        assert_eq!(payload.generation, 4);
        assert_eq!(payload.active_run_id, Some(EvidenceRunId("run-a".into())));
    }

    #[test]
    fn same_run_artifact_recovers_only_advisory_interruption() {
        let take_ref = TakeRef {
            project: 1,
            segment: 1,
            take: 2,
        };
        let loaded = || Some(loaded_status_artifact("run-a"));
        for (status, failure_code, expected) in [
            (TranscriptStatus::Pending, None, TranscriptStatus::Ok),
            (
                TranscriptStatus::Failed,
                Some("interrupted"),
                TranscriptStatus::Ok,
            ),
            (
                TranscriptStatus::Failed,
                Some("transcript-install-failed"),
                TranscriptStatus::Failed,
            ),
            (
                TranscriptStatus::Failed,
                Some("engine-failed"),
                TranscriptStatus::Failed,
            ),
        ] {
            let payload = derive_status_payload(
                take_ref.clone(),
                Some(TranscriptStatusRecord {
                    take_ownership_id: None,
                    generation: 4,
                    status,
                    phase: (status == TranscriptStatus::Pending).then_some(TranscriptPhase::Queued),
                    failure: failure_code.map(|code| TranscriptFailureSummary {
                        code: code.into(),
                        message: "fixture".into(),
                    }),
                    active_run_id: Some(EvidenceRunId("run-a".into())),
                    artifact_schema_version: Some(TRANSCRIPT_SCHEMA_VERSION),
                }),
                loaded(),
            );
            assert_eq!(payload.status, expected);
        }
    }

    #[test]
    fn artifact_without_advisory_status_has_unknown_attempt_generation() {
        let payload = derive_status_payload(
            TakeRef {
                project: 1,
                segment: 1,
                take: 2,
            },
            None,
            Some(loaded_status_artifact("run-a")),
        );
        assert_eq!(payload.status, TranscriptStatus::Ok);
        assert_eq!(payload.generation, 0);
        assert_eq!(payload.active_run_id, None);
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    const B5_NATIVE_CONFIG_ENV: &str = "RETAKEFORGE_B5_NATIVE_QUALIFICATION_CONFIG";

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    const B5_FIXTURE_PREFLIGHT_CONFIG_ENV: &str = "RETAKEFORGE_B5_FIXTURE_PREFLIGHT_CONFIG";

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    const B5_FIXTURE_PREFLIGHT_OUTPUT_ENV: &str = "RETAKEFORGE_B5_FIXTURE_PREFLIGHT_OUTPUT_PARENT";

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    const B5_FIXTURE_REMUX_CONFIG_ENV: &str = "RETAKEFORGE_B5_FIXTURE_REMUX_CONFIG";

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    const B5_FIXTURE_REMUX_RECEIPT_DIR_ENV: &str = "RETAKEFORGE_B5_FIXTURE_REMUX_RECEIPT_DIR";

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct B5NativeQualificationConfig {
        schema_version: u32,
        output_parent: PathBuf,
        model: B5FilePin,
        speech_pcm: B5SpeechPin,
        sidecar: B5FilePin,
        ffmpeg: B5FilePin,
        #[serde(default)]
        fixture_flv: Option<B5FilePin>,
        model_manifest: B5FilePin,
        model_license: B5FilePin,
        provenance_receipts: Vec<B5FilePin>,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct B5FilePin {
        path: PathBuf,
        byte_length: u64,
        sha256: String,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct B5SpeechPin {
        path: PathBuf,
        byte_length: u64,
        sha256: String,
        sample_rate_hz: u32,
        channels: u16,
        sample_format: String,
        synthetic_only: bool,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct B5FixtureRemuxConfig {
        schema_version: u32,
        run_root: PathBuf,
        original_flv: B5FilePin,
        intermediate_adts: B5FilePin,
        remuxed_flv: B5FilePin,
        ffmpeg: B5FilePin,
        source_preflight_receipt: B5FilePin,
        synthetic_pcm_sha256: String,
        remux_argv: Vec<Vec<String>>,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug)]
    struct B5AacSequenceHeaderTag {
        tag_index: u64,
        payload: Vec<u8>,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug)]
    struct B5FlvFixture {
        avc_header: Vec<u8>,
        aac_header: Vec<u8>,
        aac_sequence_headers: Vec<B5AacSequenceHeaderTag>,
        first_aac_media_tag_index: Option<u64>,
        aac_preinitialization_placeholder_count: u64,
        aac_asc: Vec<u8>,
        aac_audio_object_type: u8,
        aac_sample_rate_hz: u32,
        aac_channels: u8,
        frames: Vec<MediaFrame>,
        tag_count: u64,
        metadata_tag_count: u64,
        aac_frame_count: u64,
        video_packet_count: u64,
        keyframe_count: u64,
        max_audio_timestamp_ms: u32,
        max_video_timestamp_ms: u32,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug, Default, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct B5NativeCloseout {
        schema_version: u32,
        status: String,
        stage: String,
        error: Option<String>,
        config_path: PathBuf,
        config_sha256: String,
        run_root: PathBuf,
        test_binary_path: PathBuf,
        test_binary_sha256: String,
        backend_sidecar_path: PathBuf,
        backend_sidecar_sha256: String,
        backend_sidecar_matches_config: bool,
        engine_job_timeout_seconds: u64,
        input_hashes_verified: bool,
        model_import_status: Option<String>,
        generated_flv_sha256: Option<String>,
        generated_flv_bytes: Option<u64>,
        video_packet_count: Option<u64>,
        aac_frame_count: Option<u64>,
        source_id: Option<String>,
        take_ownership_id: Option<String>,
        media_revision: Option<TakeMediaRevision>,
        generation: Option<u64>,
        active_run_id: Option<EvidenceRunId>,
        lifecycle: Option<QualificationChildLifecycle>,
        artifact_sha256: Option<String>,
        status_sha256: Option<String>,
        artifact_validated: bool,
        recovery_invoked: bool,
        recovery_preserved_artifact: bool,
        reopen_loaded_expected_project: bool,
        reopen_loaded_expected_spool: bool,
        reopen_loaded_same_owner: bool,
        reopen_loaded_same_artifact: bool,
        elapsed_ms: Option<u64>,
        qualification_limit: String,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug, Default, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct B5FixturePreflightCloseout {
        schema_version: u32,
        status: String,
        stage: String,
        error: Option<String>,
        config_path: PathBuf,
        config_sha256: String,
        run_root: PathBuf,
        input_hashes_verified: bool,
        model_source_read_or_hash_count: u64,
        model_import_count: u64,
        runtime_or_ready_count: u64,
        sidecar_spawn_count: u64,
        production_transcription_call_count: u64,
        ffmpeg_encode_attempt_count: u64,
        ffmpeg_encode_success_count: u64,
        speech_pcm_path: PathBuf,
        speech_pcm_sha256: String,
        speech_pcm_bytes: u64,
        speech_pcm_duration_ms: Option<u64>,
        ffmpeg_path: PathBuf,
        ffmpeg_sha256: String,
        ffmpeg_bytes: u64,
        video_profile: String,
        generated_flv_path: PathBuf,
        generated_flv_sha256: Option<String>,
        generated_flv_bytes: Option<u64>,
        tag_count: Option<u64>,
        metadata_tag_count: Option<u64>,
        video_packet_count: Option<u64>,
        keyframe_count: Option<u64>,
        aac_frame_count: Option<u64>,
        max_audio_timestamp_ms: Option<u32>,
        max_video_timestamp_ms: Option<u32>,
        aac_audio_object_type: Option<u8>,
        aac_sample_rate_hz: Option<u32>,
        aac_channels: Option<u8>,
        aac_asc_hex: Option<String>,
        aac_asc_length: Option<usize>,
        avc_sequence_header_sha256: Option<String>,
        aac_sequence_header_sha256: Option<String>,
        frame_payload_sha256: Option<String>,
        aac_derived_duration_ms: Option<u64>,
        source_free_fixture_facts: bool,
        elapsed_ms: Option<u64>,
        qualification_limit: String,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug, Default, Serialize)]
    #[serde(rename_all = "camelCase")]
    struct B5FixtureRemuxCloseout {
        schema_version: u32,
        status: String,
        stage: String,
        error: Option<String>,
        config_path: PathBuf,
        config_sha256: String,
        input_run_root: PathBuf,
        receipt_directory: PathBuf,
        reservation_path: PathBuf,
        closeout_path: PathBuf,
        input_hashes_verified: bool,
        parser_regressions_passed: bool,
        original_flv_sha256: String,
        original_flv_bytes: u64,
        remuxed_flv_sha256: String,
        remuxed_flv_bytes: u64,
        original_tag_count: Option<u64>,
        remuxed_tag_count: Option<u64>,
        original_metadata_tag_count: Option<u64>,
        remuxed_metadata_tag_count: Option<u64>,
        original_aac_packet_count: Option<u64>,
        remuxed_aac_packet_count: Option<u64>,
        original_aac_payload_sha256: Option<String>,
        remuxed_aac_payload_sha256: Option<String>,
        original_video_packet_count: Option<u64>,
        remuxed_video_packet_count: Option<u64>,
        original_video_payload_sha256: Option<String>,
        remuxed_video_payload_sha256: Option<String>,
        original_avc_header_sha256: Option<String>,
        remuxed_avc_header_sha256: Option<String>,
        original_keyframe_count: Option<u64>,
        remuxed_keyframe_count: Option<u64>,
        original_audio_timestamp_sha256: Option<String>,
        remuxed_audio_timestamp_sha256: Option<String>,
        original_video_timestamp_sha256: Option<String>,
        remuxed_video_timestamp_sha256: Option<String>,
        audio_timestamps_identical: bool,
        video_timestamps_identical: bool,
        audio_timestamp_math_valid: bool,
        audio_changed_timestamp_count: Option<u64>,
        audio_maximum_absolute_delta_ms: Option<u32>,
        audio_original_21ms_interval_count: Option<u64>,
        audio_original_22ms_interval_count: Option<u64>,
        audio_remuxed_21ms_interval_count: Option<u64>,
        audio_remuxed_22ms_interval_count: Option<u64>,
        audio_rounding_rule: Option<String>,
        aac_payloads_identical: bool,
        video_payloads_identical: bool,
        avc_config_identical: bool,
        original_aac_sequence_header_count: Option<usize>,
        remuxed_aac_sequence_header_count: Option<usize>,
        remuxed_aac_preinitialization_placeholder_count: Option<u64>,
        original_aac_asc_hex: Option<String>,
        original_aac_asc_length: Option<usize>,
        remuxed_aac_asc_hex: Option<String>,
        remuxed_aac_asc_length: Option<usize>,
        remuxed_aac_audio_object_type: Option<u8>,
        remuxed_aac_sample_rate_hz: Option<u32>,
        remuxed_aac_channels: Option<u8>,
        original_aac_duration_ms: Option<u64>,
        remuxed_aac_duration_ms: Option<u64>,
        original_max_audio_timestamp_ms: Option<u32>,
        remuxed_max_audio_timestamp_ms: Option<u32>,
        original_max_video_timestamp_ms: Option<u32>,
        remuxed_max_video_timestamp_ms: Option<u32>,
        model_source_read_or_hash_count: u64,
        model_import_count: u64,
        runtime_or_ready_count: u64,
        sidecar_spawn_count: u64,
        production_transcription_call_count: u64,
        ffmpeg_encode_count: u64,
        ffmpeg_copy_remux_count: u64,
        elapsed_ms: Option<u64>,
        qualification_limit: String,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_hash_file(path: &Path, max_bytes: u64) -> Result<(u64, String), String> {
        let metadata = fs::symlink_metadata(path)
            .map_err(|error| format!("could not inspect {}: {error}", path.display()))?;
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            return Err(format!(
                "{} is not a regular non-symlink file",
                path.display()
            ));
        }
        if metadata.len() > max_bytes {
            return Err(format!(
                "{} exceeds the bounded hash size {}",
                path.display(),
                max_bytes
            ));
        }
        let mut file = File::open(path)
            .map_err(|error| format!("could not open {}: {error}", path.display()))?;
        let mut digest = Sha256::new();
        let mut total = 0_u64;
        let mut buffer = [0_u8; 1024 * 1024];
        loop {
            let read = file
                .read(&mut buffer)
                .map_err(|error| format!("could not read {}: {error}", path.display()))?;
            if read == 0 {
                break;
            }
            total = total
                .checked_add(read as u64)
                .ok_or_else(|| "qualification hash byte count overflowed".to_string())?;
            digest.update(&buffer[..read]);
        }
        Ok((total, format!("{:x}", digest.finalize())))
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_verify_pin(pin: &B5FilePin, max_bytes: u64) -> Result<(), String> {
        if !pin.path.is_absolute()
            || pin.sha256.len() != 64
            || !pin
                .sha256
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        {
            return Err("qualification input pin is malformed".to_string());
        }
        let (length, digest) = b5_hash_file(&pin.path, max_bytes)?;
        if length != pin.byte_length || digest != pin.sha256 {
            return Err(format!(
                "qualification input drifted: {}",
                pin.path.display()
            ));
        }
        Ok(())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_private_directory(path: &Path) -> Result<(), String> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err(format!(
                    "unsafe qualification directory: {}",
                    path.display()
                ));
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir(path).map_err(|error| {
                    format!(
                        "could not create qualification directory {}: {error}",
                        path.display()
                    )
                })?;
            }
            Err(error) => return Err(error.to_string()),
        }
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_write_private_json(path: &Path, value: &impl Serialize) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
        if bytes.len() > 1024 * 1024 {
            return Err("qualification receipt exceeded one MiB".to_string());
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        let mut file = options.open(path).map_err(|error| error.to_string())?;
        file.write_all(&bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_read_config(path: &Path) -> Result<B5NativeQualificationConfig, String> {
        let (length, _) = b5_hash_file(path, 64 * 1024)?;
        if length == 0 {
            return Err("qualification config is empty".to_string());
        }
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        let config: B5NativeQualificationConfig =
            serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        if config.schema_version != 1
            || !config.output_parent.is_absolute()
            || config.provenance_receipts.len() > 8
            || !config.speech_pcm.synthetic_only
            || config.speech_pcm.sample_rate_hz != 16_000
            || config.speech_pcm.channels != 1
            || config.speech_pcm.sample_format != "s16le"
        {
            return Err("qualification config is outside the approved schema".to_string());
        }
        Ok(config)
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_read_fixture_remux_config(path: &Path) -> Result<B5FixtureRemuxConfig, String> {
        let (length, _) = b5_hash_file(path, 64 * 1024)?;
        if length == 0 {
            return Err("fixture remux config is empty".to_string());
        }
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        let config: B5FixtureRemuxConfig =
            serde_json::from_slice(&bytes).map_err(|error| error.to_string())?;
        if config.schema_version != 1
            || !config.run_root.is_absolute()
            || config.remux_argv.len() != 2
            || config.synthetic_pcm_sha256.len() != 64
        {
            return Err("fixture remux config is outside the approved schema".to_string());
        }
        Ok(config)
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_generate_flv(
        ffmpeg: &Path,
        speech: &Path,
        output: &Path,
        stderr_path: &Path,
    ) -> Result<(), String> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        let stderr = options
            .open(stderr_path)
            .map_err(|error| error.to_string())?;
        let status = Command::new(ffmpeg)
            .args([
                OsStr::new("-nostdin"),
                OsStr::new("-hide_banner"),
                OsStr::new("-nostats"),
                OsStr::new("-loglevel"),
                OsStr::new("error"),
                OsStr::new("-f"),
                OsStr::new("s16le"),
                OsStr::new("-ar"),
                OsStr::new("16000"),
                OsStr::new("-ac"),
                OsStr::new("1"),
                OsStr::new("-i"),
            ])
            .arg(speech)
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=c=black:s=64x64:r=30",
                "-shortest",
                "-map",
                "1:v:0",
                "-map",
                "0:a:0",
                "-c:v",
                "libopenh264",
                "-profile:v",
                "constrained_baseline",
                "-g",
                "10000",
                "-bf",
                "0",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-profile:a",
                "aac_low",
                "-ar",
                "48000",
                "-ac",
                "1",
                "-b:a",
                "96k",
                "-f",
                "flv",
                "-n",
            ])
            .arg(output)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::from(stderr))
            .status()
            .map_err(|error| format!("could not start pinned ffmpeg: {error}"))?;
        if !status.success() {
            return Err(format!("ffmpeg fixture generation failed: {status}"));
        }
        Ok(())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_u24(bytes: &[u8]) -> u32 {
        (u32::from(bytes[0]) << 16) | (u32::from(bytes[1]) << 8) | u32::from(bytes[2])
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_parse_generated_flv_structure(path: &Path) -> Result<B5FlvFixture, String> {
        const MAX_FLV_BYTES: u64 = 64 * 1024 * 1024;
        const MAX_TAG_BYTES: usize = 8 * 1024 * 1024;
        const MAX_TAGS: usize = 100_000;
        let (length, _) = b5_hash_file(path, MAX_FLV_BYTES)?;
        let bytes = fs::read(path).map_err(|error| error.to_string())?;
        if length as usize != bytes.len()
            || bytes.len() < 13
            || &bytes[..3] != b"FLV"
            || bytes[3] != 1
        {
            return Err("generated FLV header is invalid".to_string());
        }
        let data_offset = u32::from_be_bytes([bytes[5], bytes[6], bytes[7], bytes[8]]) as usize;
        let mut cursor = data_offset
            .checked_add(4)
            .ok_or_else(|| "FLV data offset overflowed".to_string())?;
        if data_offset < 9 || cursor > bytes.len() {
            return Err("generated FLV data offset is invalid".to_string());
        }

        let mut avc_header: Option<Vec<u8>> = None;
        let mut aac_header: Option<Vec<u8>> = None;
        let mut aac_sequence_headers = Vec::new();
        let mut first_aac_media_tag_index: Option<u64> = None;
        let mut frames = Vec::new();
        let mut metadata_tag_count = 0_u64;
        let mut aac_frame_count = 0_u64;
        let mut video_packet_count = 0_u64;
        let mut keyframe_count = 0_u64;
        let mut max_audio_timestamp_ms = 0_u32;
        let mut max_video_timestamp_ms = 0_u32;
        let mut previous_audio_timestamp_ms: Option<u32> = None;
        let mut previous_video_timestamp_ms: Option<u32> = None;
        let mut tags = 0_usize;
        while cursor < bytes.len() {
            tags = tags.saturating_add(1);
            if tags > MAX_TAGS || cursor + 11 > bytes.len() {
                return Err("generated FLV tag count or header is invalid".to_string());
            }
            let tag_type = bytes[cursor];
            let data_size = b5_u24(&bytes[cursor + 1..cursor + 4]) as usize;
            if data_size > MAX_TAG_BYTES {
                return Err("generated FLV tag exceeds the bounded size".to_string());
            }
            let timestamp =
                b5_u24(&bytes[cursor + 4..cursor + 7]) | (u32::from(bytes[cursor + 7]) << 24);
            if bytes[cursor + 8..cursor + 11] != [0, 0, 0] {
                return Err("generated FLV stream id is nonzero".to_string());
            }
            let payload_start = cursor + 11;
            let payload_end = payload_start
                .checked_add(data_size)
                .ok_or_else(|| "generated FLV tag length overflowed".to_string())?;
            let next = payload_end
                .checked_add(4)
                .ok_or_else(|| "generated FLV previous-tag offset overflowed".to_string())?;
            if next > bytes.len() {
                return Err("generated FLV tag is truncated".to_string());
            }
            let previous_size = u32::from_be_bytes([
                bytes[payload_end],
                bytes[payload_end + 1],
                bytes[payload_end + 2],
                bytes[payload_end + 3],
            ]) as usize;
            if previous_size != 11 + data_size {
                return Err("generated FLV previous-tag size is inconsistent".to_string());
            }
            let payload = &bytes[payload_start..payload_end];
            match tag_type {
                9 if payload.len() >= 5 && payload[0] & 0x0f == 7 => match payload[1] {
                    0 => {
                        if avc_header.replace(payload.to_vec()).is_some() {
                            return Err("generated FLV changed its AVC sequence header".to_string());
                        }
                    }
                    1 => {
                        if previous_video_timestamp_ms.is_some_and(|previous| timestamp < previous)
                        {
                            return Err("generated FLV video packet timestamps are not monotonic"
                                .to_string());
                        }
                        previous_video_timestamp_ms = Some(timestamp);
                        video_packet_count = video_packet_count.saturating_add(1);
                        max_video_timestamp_ms = max_video_timestamp_ms.max(timestamp);
                        if payload[0] >> 4 == 1 {
                            keyframe_count = keyframe_count.saturating_add(1);
                        }
                        frames.push(MediaFrame {
                            data: payload.to_vec(),
                            timestamp_ms: timestamp,
                            is_video: true,
                        });
                    }
                    2 => {
                        if payload.len() != 5 || payload[2..5] != [0, 0, 0] {
                            return Err("generated FLV has an invalid AVC end-of-sequence packet"
                                .to_string());
                        }
                    }
                    _ => return Err("generated FLV has an invalid AVC packet type".to_string()),
                },
                8 if payload.len() >= 2 && payload[0] >> 4 == 10 => match payload[1] {
                    0 => {
                        let tag_index = u64::try_from(tags)
                            .map_err(|_| "generated FLV tag index exceeded u64".to_string())?;
                        aac_sequence_headers.push(B5AacSequenceHeaderTag {
                            tag_index,
                            payload: payload.to_vec(),
                        });
                        if payload.len() > 2 && aac_header.is_none() {
                            aac_header = Some(payload.to_vec());
                        }
                    }
                    1 => {
                        let tag_index = u64::try_from(tags)
                            .map_err(|_| "generated FLV tag index exceeded u64".to_string())?;
                        first_aac_media_tag_index.get_or_insert(tag_index);
                        if previous_audio_timestamp_ms.is_some_and(|previous| timestamp < previous)
                        {
                            return Err("generated FLV audio packet timestamps are not monotonic"
                                .to_string());
                        }
                        previous_audio_timestamp_ms = Some(timestamp);
                        aac_frame_count = aac_frame_count.saturating_add(1);
                        max_audio_timestamp_ms = max_audio_timestamp_ms.max(timestamp);
                        frames.push(MediaFrame {
                            data: payload.to_vec(),
                            timestamp_ms: timestamp,
                            is_video: false,
                        });
                    }
                    _ => return Err("generated FLV has an invalid AAC packet type".to_string()),
                },
                8 | 9 => return Err("generated FLV contains an unqualified codec".to_string()),
                18 => metadata_tag_count = metadata_tag_count.saturating_add(1),
                _ => return Err("generated FLV contains an unexpected tag type".to_string()),
            }
            cursor = next;
        }
        let avc_header = avc_header.ok_or_else(|| "generated FLV has no AVC header".to_string())?;
        let aac_header = aac_header
            .ok_or_else(|| "generated FLV has no nonempty AAC sequence header".to_string())?;
        let aac_preinitialization_placeholder_count = aac_sequence_headers
            .iter()
            .filter(|header| header.payload == [0xaf, 0x00])
            .count() as u64;
        let aac = crate::stitcher::fmp4::parse_aac_config(&aac_header)?;
        Ok(B5FlvFixture {
            avc_header,
            aac_header,
            aac_sequence_headers,
            first_aac_media_tag_index,
            aac_preinitialization_placeholder_count,
            aac_asc: aac.asc,
            aac_audio_object_type: aac.audio_object_type,
            aac_sample_rate_hz: aac.sample_rate,
            aac_channels: aac.channels,
            frames,
            tag_count: u64::try_from(tags)
                .map_err(|_| "generated FLV tag count exceeded u64".to_string())?,
            metadata_tag_count,
            aac_frame_count,
            video_packet_count,
            keyframe_count,
            max_audio_timestamp_ms,
            max_video_timestamp_ms,
        })
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_require_eligible_flv_fixture(fixture: &B5FlvFixture) -> Result<(), String> {
        let first_media_tag = fixture
            .first_aac_media_tag_index
            .ok_or_else(|| "generated FLV has no AAC media packet".to_string())?;
        let (placeholder_count, valid_header) = match fixture.aac_sequence_headers.as_slice() {
            [valid]
                if valid.payload.len() > 2 && valid.tag_index < first_media_tag =>
            {
                (0_u64, valid)
            }
            [empty, valid]
                if empty.payload == [0xaf, 0x00]
                    && empty.tag_index < valid.tag_index
                    && valid.payload.len() > 2
                    && valid.tag_index < first_media_tag =>
            {
                (1_u64, valid)
            }
            _ => {
                return Err(
                    "generated FLV AAC initialization is not optional-leading-empty then one valid config before media"
                        .to_string(),
                )
            }
        };
        if placeholder_count != fixture.aac_preinitialization_placeholder_count
            || valid_header.payload != fixture.aac_header
        {
            return Err("generated FLV AAC initialization identity is inconsistent".to_string());
        }
        if fixture.aac_audio_object_type != 2
            || fixture.aac_sample_rate_hz != 48_000
            || fixture.aac_channels != 1
            || fixture.aac_asc.len() != 2
            || fixture.aac_asc[1] & 0x07 != 0
        {
            return Err(
                "generated FLV AAC config is not plain 1024-sample AAC-LC 48 kHz mono".to_string(),
            );
        }
        if fixture.avc_header.is_empty()
            || fixture.aac_header.is_empty()
            || fixture.video_packet_count == 0
            || fixture.keyframe_count == 0
            || fixture.aac_frame_count == 0
            || fixture.frames.len() > 100_000
        {
            return Err("generated FLV lacks required bounded H.264/AAC evidence".to_string());
        }
        Ok(())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_parse_generated_flv(path: &Path) -> Result<B5FlvFixture, String> {
        let fixture = b5_parse_generated_flv_structure(path)?;
        b5_require_eligible_flv_fixture(&fixture)?;
        Ok(fixture)
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_push_synthetic_flv_tag(
        bytes: &mut Vec<u8>,
        tag_type: u8,
        timestamp_ms: u32,
        payload: &[u8],
    ) {
        let payload_len = u32::try_from(payload.len()).expect("synthetic payload fits u32");
        bytes.push(tag_type);
        bytes.extend_from_slice(&payload_len.to_be_bytes()[1..]);
        let timestamp_bytes = timestamp_ms.to_be_bytes();
        bytes.extend_from_slice(&timestamp_bytes[1..]);
        bytes.push(timestamp_bytes[0]);
        bytes.extend_from_slice(&[0, 0, 0]);
        bytes.extend_from_slice(payload);
        bytes.extend_from_slice(&(11 + payload_len).to_be_bytes());
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_parse_synthetic_flv(tags: &[(u8, u32, &[u8])]) -> Result<B5FlvFixture, String> {
        let mut bytes = b"FLV\x01\x05\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        for (tag_type, timestamp_ms, payload) in tags {
            b5_push_synthetic_flv_tag(&mut bytes, *tag_type, *timestamp_ms, payload);
        }
        let nonce = SourceId::mint().map_err(|error| error.to_string())?;
        let directory = std::env::temp_dir().join(format!(
            "retakeforge-b5-parser-{}-{}",
            std::process::id(),
            nonce.to_hex()
        ));
        fs::create_dir(&directory).map_err(|error| error.to_string())?;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
        let path = directory.join("fixture.flv");
        let result = (|| {
            let mut options = OpenOptions::new();
            options.write(true).create_new(true).mode(0o600);
            let mut file = options.open(&path).map_err(|error| error.to_string())?;
            file.write_all(&bytes).map_err(|error| error.to_string())?;
            file.sync_all().map_err(|error| error.to_string())?;
            b5_parse_generated_flv(&path)
        })();
        let cleanup = fs::remove_dir_all(&directory).map_err(|error| error.to_string());
        match (result, cleanup) {
            (Ok(fixture), Ok(())) => Ok(fixture),
            (Err(error), _) => Err(error),
            (Ok(_), Err(error)) => Err(error),
        }
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    fn b5_fixture_parser_accepts_legal_eos_after_later_audio() {
        let avc_header = [0x17, 0x00, 0, 0, 0, 1];
        let aac_header = [0xaf, 0x00, 0x11, 0x88];
        let video_packet = [0x17, 0x01, 0, 0, 0, 1];
        let audio_packet = [0xaf, 0x01, 1];
        let avc_end = [0x17, 0x02, 0, 0, 0];
        let fixture = b5_parse_synthetic_flv(&[
            (9, 0, &avc_header),
            (8, 0, &aac_header),
            (9, 100, &video_packet),
            (8, 120, &audio_packet),
            (9, 100, &avc_end),
        ])
        .expect("legal AVC EOS control metadata may follow later audio");
        assert_eq!(fixture.video_packet_count, 1);
        assert_eq!(fixture.aac_frame_count, 1);
        assert_eq!(fixture.keyframe_count, 1);
        assert_eq!(fixture.frames.len(), 2);
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    fn b5_fixture_parser_rejects_actual_video_timestamp_regression() {
        let avc_header = [0x17, 0x00, 0, 0, 0, 1];
        let aac_header = [0xaf, 0x00, 0x11, 0x88];
        let keyframe = [0x17, 0x01, 0, 0, 0, 1];
        let regressed_interframe = [0x27, 0x01, 0, 0, 0, 2];
        let audio_packet = [0xaf, 0x01, 1];
        let error = b5_parse_synthetic_flv(&[
            (9, 0, &avc_header),
            (8, 0, &aac_header),
            (9, 100, &keyframe),
            (8, 120, &audio_packet),
            (9, 90, &regressed_interframe),
        ])
        .expect_err("actual video media timestamp regression must fail closed");
        assert_eq!(
            error,
            "generated FLV video packet timestamps are not monotonic"
        );
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    fn b5_fixture_parser_accepts_one_leading_empty_aac_initialization() {
        let avc_header = [0x17, 0x00, 0, 0, 0, 1];
        let empty_aac_initialization = [0xaf, 0x00];
        let valid_aac_header = [0xaf, 0x00, 0x11, 0x88];
        let video_packet = [0x17, 0x01, 0, 0, 0, 1];
        let audio_packet = [0xaf, 0x01, 1];
        let fixture = b5_parse_synthetic_flv(&[
            (9, 0, &avc_header),
            (8, 0, &empty_aac_initialization),
            (8, 0, &valid_aac_header),
            (9, 0, &video_packet),
            (8, 0, &audio_packet),
        ])
        .expect("one leading empty AAC initialization may precede the strict config");
        assert_eq!(fixture.aac_preinitialization_placeholder_count, 1);
        assert_eq!(fixture.aac_header, valid_aac_header);
        assert_eq!(fixture.aac_asc, [0x11, 0x88]);
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    fn b5_fixture_parser_rejects_invalid_aac_initialization_sequences() {
        let avc_header = [0x17, 0x00, 0, 0, 0, 1];
        let empty = [0xaf, 0x00];
        let valid = [0xaf, 0x00, 0x11, 0x88];
        let changed = [0xaf, 0x00, 0x12, 0x08];
        let video = [0x17, 0x01, 0, 0, 0, 1];
        let audio = [0xaf, 0x01, 1];
        let cases: &[&[(u8, u32, &[u8])]] = &[
            &[
                (9, 0, &avc_header),
                (8, 0, &empty),
                (9, 0, &video),
                (8, 0, &audio),
                (8, 1, &valid),
            ],
            &[
                (9, 0, &avc_header),
                (8, 0, &valid),
                (9, 0, &video),
                (8, 0, &audio),
                (8, 1, &empty),
            ],
            &[
                (9, 0, &avc_header),
                (8, 0, &empty),
                (8, 0, &empty),
                (8, 0, &valid),
                (9, 0, &video),
                (8, 0, &audio),
            ],
            &[
                (9, 0, &avc_header),
                (8, 0, &valid),
                (8, 0, &changed),
                (9, 0, &video),
                (8, 0, &audio),
            ],
        ];
        for tags in cases {
            let error = b5_parse_synthetic_flv(tags)
                .expect_err("invalid AAC initialization order must fail closed");
            assert!(
                error.contains("AAC initialization"),
                "unexpected initialization error: {error}"
            );
        }
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    fn b5_fixture_parser_rejects_sole_extended_aac_configuration() {
        let avc_header = [0x17, 0x00, 0, 0, 0, 1];
        let extended_aac_header = [0xaf, 0x00, 0x11, 0x88, 0x56, 0xe5, 0x00];
        let video = [0x17, 0x01, 0, 0, 0, 1];
        let audio = [0xaf, 0x01, 1];
        let error = b5_parse_synthetic_flv(&[
            (9, 0, &avc_header),
            (8, 0, &extended_aac_header),
            (9, 0, &video),
            (8, 0, &audio),
        ])
        .expect_err("a sole extended AAC config must remain ineligible");
        assert_eq!(
            error,
            "generated FLV AAC config is not plain 1024-sample AAC-LC 48 kHz mono"
        );
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_fixture_timestamp_samples() -> (Vec<u32>, Vec<u32>) {
        let original = (0_u64..800)
            .map(|index| u32::try_from(index * 1024 * 1000 / 48_000).unwrap())
            .collect::<Vec<_>>();
        let remuxed = (0_u64..800)
            .map(|index| u32::try_from((index * 1024 * 1000 + 24_000) / 48_000).unwrap())
            .collect::<Vec<_>>();
        (original, remuxed)
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    fn b5_fixture_timestamp_math_accepts_standard_nearest_millisecond_rescale() {
        let (original, remuxed) = b5_fixture_timestamp_samples();
        let proof = b5_audio_timestamp_rescale_proof(&original, &remuxed)
            .expect("standard rational AAC timestamp rescaling must qualify");
        assert_eq!(proof.changed_timestamp_count, 266);
        assert_eq!(proof.maximum_absolute_delta_ms, 1);
        assert_eq!(proof.original_21ms_interval_count, 533);
        assert_eq!(proof.original_22ms_interval_count, 266);
        assert_eq!(proof.remuxed_21ms_interval_count, 533);
        assert_eq!(proof.remuxed_22ms_interval_count, 266);
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    fn b5_fixture_timestamp_math_rejects_corruption_gap_and_two_ms_delta() {
        let (original, remuxed) = b5_fixture_timestamp_samples();

        let mut corrupted_cadence = remuxed.clone();
        corrupted_cadence[10] = corrupted_cadence[10].saturating_add(1);
        assert!(b5_audio_timestamp_rescale_proof(&original, &corrupted_cadence).is_err());

        let mut packet_gap = remuxed.clone();
        packet_gap.remove(400);
        assert!(b5_audio_timestamp_rescale_proof(&original, &packet_gap).is_err());

        let mut two_ms_delta = remuxed;
        two_ms_delta[2] = original[2].saturating_add(2);
        assert!(b5_audio_timestamp_rescale_proof(&original, &two_ms_delta).is_err());
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_prepare_run_root(output_parent: &Path) -> Result<PathBuf, String> {
        if !output_parent.is_absolute() {
            return Err("qualification output parent is not absolute".to_string());
        }
        match fs::symlink_metadata(output_parent) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_dir() => {
                return Err("qualification output parent is not a real directory".to_string())
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                fs::create_dir_all(output_parent).map_err(|error| error.to_string())?;
            }
            Err(error) => return Err(error.to_string()),
        }
        fs::set_permissions(output_parent, fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
        let nonce = SourceId::mint().map_err(|error| error.to_string())?;
        let timestamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
        let run_root = output_parent.join(format!(
            "run-{timestamp}-{}-{}",
            std::process::id(),
            nonce.to_hex()
        ));
        fs::create_dir(&run_root).map_err(|error| error.to_string())?;
        fs::set_permissions(&run_root, fs::Permissions::from_mode(0o700))
            .map_err(|error| error.to_string())?;
        for child in ["app-data", "media", "receipts"] {
            let path = run_root.join(child);
            fs::create_dir(&path).map_err(|error| error.to_string())?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o700))
                .map_err(|error| error.to_string())?;
        }
        Ok(run_root)
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_write_json_new(path: &Path, value: &impl Serialize) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
        if bytes.len() > 1024 * 1024 {
            return Err("qualification receipt exceeds one MiB".to_string());
        }
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(0o600);
        let mut file = options.open(path).map_err(|error| error.to_string())?;
        file.write_all(&bytes).map_err(|error| error.to_string())?;
        file.sync_all().map_err(|error| error.to_string())?;
        Ok(())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_verify_event_contract(
        events: &[TranscriptUpdatedPayload],
        job: &TranscriptionJob,
    ) -> Result<(), String> {
        let expected_keys = [
            "projectId",
            "takeId",
            "generation",
            "status",
            "phase",
            "progress",
            "activeRunId",
            "artifactSchemaVersion",
            "staleArtifactAvailable",
            "error",
        ]
        .into_iter()
        .map(str::to_string)
        .collect::<BTreeSet<_>>();
        if events.is_empty() {
            return Err("the production coordinator emitted no events".to_string());
        }
        let expected_generation = job.identity.generation.to_string();
        for event in events {
            let value = serde_json::to_value(event).map_err(|error| error.to_string())?;
            let object = value
                .as_object()
                .ok_or_else(|| "C11 event did not serialize as an object".to_string())?;
            let keys = object.keys().cloned().collect::<BTreeSet<_>>();
            if keys != expected_keys {
                return Err(format!("C11 event keys drifted: {keys:?}"));
            }
            if event.project_id != job.identity.project_id
                || event.take_id != job.identity.take_id
                || event.generation != job.identity.generation
                || event.active_run_id.as_ref() != Some(&job.identity.run_id)
                || object.get("generation").and_then(serde_json::Value::as_str)
                    != Some(expected_generation.as_str())
            {
                return Err("C11 event identity drifted within one attempt".to_string());
            }
        }

        let required_phases = [
            TranscriptPhase::Queued,
            TranscriptPhase::ResolvingMedia,
            TranscriptPhase::DecodingAudio,
            TranscriptPhase::Transcribing,
            TranscriptPhase::WritingArtifact,
        ];
        let mut cursor = 0_usize;
        for phase in required_phases {
            let relative = events[cursor..]
                .iter()
                .position(|event| event.phase == Some(phase))
                .ok_or_else(|| format!("required transcript phase {phase:?} was not emitted"))?;
            cursor += relative + 1;
        }
        let final_event = events
            .last()
            .ok_or_else(|| "the production coordinator emitted no final event".to_string())?;
        if final_event.status != TranscriptStatus::Ok
            || final_event.phase.is_some()
            || final_event.artifact_schema_version != Some(TRANSCRIPT_SCHEMA_VERSION)
            || final_event.error.is_some()
        {
            return Err("the final C11 event was not one coherent success".to_string());
        }
        Ok(())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_sha256_bytes(bytes: &[u8]) -> String {
        format!("{:x}", Sha256::digest(bytes))
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_frame_payload_sha256(frames: &[MediaFrame]) -> Result<String, String> {
        let mut digest = Sha256::new();
        for frame in frames {
            digest.update([u8::from(frame.is_video)]);
            digest.update(frame.timestamp_ms.to_be_bytes());
            digest.update(
                u64::try_from(frame.data.len())
                    .map_err(|_| "fixture frame length exceeded u64".to_string())?
                    .to_be_bytes(),
            );
            digest.update(&frame.data);
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_ordered_compressed_payload_sha256(
        fixture: &B5FlvFixture,
        video: bool,
    ) -> Result<String, String> {
        let mut digest = Sha256::new();
        for frame in fixture
            .frames
            .iter()
            .filter(|frame| frame.is_video == video)
        {
            let prefix = if video { 5 } else { 2 };
            let payload = frame
                .data
                .get(prefix..)
                .ok_or_else(|| "fixture compressed packet header is truncated".to_string())?;
            digest.update(
                u64::try_from(payload.len())
                    .map_err(|_| "fixture compressed payload length exceeded u64".to_string())?
                    .to_be_bytes(),
            );
            digest.update(payload);
        }
        Ok(format!("{:x}", digest.finalize()))
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_track_timestamps(fixture: &B5FlvFixture, video: bool) -> Vec<u32> {
        fixture
            .frames
            .iter()
            .filter(|frame| frame.is_video == video)
            .map(|frame| frame.timestamp_ms)
            .collect()
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_timestamp_sha256(timestamps: &[u32]) -> String {
        let mut digest = Sha256::new();
        for timestamp in timestamps {
            digest.update(timestamp.to_be_bytes());
        }
        format!("{:x}", digest.finalize())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[derive(Debug)]
    struct B5AudioTimestampRescaleProof {
        changed_timestamp_count: u64,
        maximum_absolute_delta_ms: u32,
        original_21ms_interval_count: u64,
        original_22ms_interval_count: u64,
        remuxed_21ms_interval_count: u64,
        remuxed_22ms_interval_count: u64,
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_audio_timestamp_rescale_proof(
        original: &[u32],
        remuxed: &[u32],
    ) -> Result<B5AudioTimestampRescaleProof, String> {
        const EXPECTED_AAC_PACKETS: usize = 800;
        const FRAME_SAMPLES: u64 = 1024;
        const SAMPLE_RATE_HZ: u64 = 48_000;
        const MILLIS_PER_SECOND: u64 = 1000;

        b5_require(
            original.len() == EXPECTED_AAC_PACKETS && remuxed.len() == EXPECTED_AAC_PACKETS,
            "fixture AAC timestamp sequence has a packet gap or count drift",
        )?;
        b5_require(
            original.windows(2).all(|pair| pair[0] <= pair[1])
                && remuxed.windows(2).all(|pair| pair[0] <= pair[1]),
            "fixture AAC timestamps contain a backwards media frame",
        )?;
        b5_require(
            original.first() == remuxed.first()
                && original.last() == remuxed.last()
                && original.first() == Some(&0),
            "fixture AAC timestamp endpoints changed during rescaling",
        )?;

        let mut changed_timestamp_count = 0_u64;
        let mut maximum_absolute_delta_ms = 0_u32;
        for (index, (&before, &after)) in original.iter().zip(remuxed).enumerate() {
            let numerator = u64::try_from(index)
                .map_err(|_| "fixture AAC frame index exceeded u64".to_string())?
                .checked_mul(FRAME_SAMPLES)
                .and_then(|samples| samples.checked_mul(MILLIS_PER_SECOND))
                .ok_or_else(|| "fixture AAC timestamp numerator overflowed".to_string())?;
            let expected_before = u32::try_from(numerator / SAMPLE_RATE_HZ)
                .map_err(|_| "fixture AAC source timestamp overflowed".to_string())?;
            let expected_after = numerator
                .checked_add(SAMPLE_RATE_HZ / 2)
                .map(|rounded| rounded / SAMPLE_RATE_HZ)
                .and_then(|value| u32::try_from(value).ok())
                .ok_or_else(|| "fixture AAC rounded timestamp overflowed".to_string())?;
            b5_require(
                before == expected_before,
                "source AAC timestamp does not match floor-millisecond rational rescaling",
            )?;
            b5_require(
                after == expected_after,
                "remuxed AAC timestamp does not match nearest-millisecond rational rescaling",
            )?;
            let delta = before.abs_diff(after);
            b5_require(
                delta <= 1,
                "remuxed AAC timestamp differs from the source by more than 1 ms",
            )?;
            if delta != 0 {
                changed_timestamp_count = changed_timestamp_count.saturating_add(1);
                maximum_absolute_delta_ms = maximum_absolute_delta_ms.max(delta);
            }
        }

        let cadence_counts = |timestamps: &[u32]| -> Result<(u64, u64), String> {
            let mut count_21 = 0_u64;
            let mut count_22 = 0_u64;
            for pair in timestamps.windows(2) {
                match pair[1] - pair[0] {
                    21 => count_21 = count_21.saturating_add(1),
                    22 => count_22 = count_22.saturating_add(1),
                    _ => return Err("fixture AAC cadence contains an unexpected interval".into()),
                }
            }
            Ok((count_21, count_22))
        };
        let (original_21, original_22) = cadence_counts(original)?;
        let (remuxed_21, remuxed_22) = cadence_counts(remuxed)?;
        b5_require(
            (original_21, original_22) == (remuxed_21, remuxed_22)
                && original_21 == 533
                && original_22 == 266,
            "fixture AAC cumulative cadence counts changed during rescaling",
        )?;

        Ok(B5AudioTimestampRescaleProof {
            changed_timestamp_count,
            maximum_absolute_delta_ms,
            original_21ms_interval_count: original_21,
            original_22ms_interval_count: original_22,
            remuxed_21ms_interval_count: remuxed_21,
            remuxed_22ms_interval_count: remuxed_22,
        })
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_private_mode(path: &Path) -> Result<u32, String> {
        fs::symlink_metadata(path)
            .map(|metadata| metadata.permissions().mode() & 0o777)
            .map_err(|error| format!("could not inspect mode for {}: {error}", path.display()))
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_require(condition: bool, message: impl Into<String>) -> Result<(), String> {
        condition.then_some(()).ok_or_else(|| message.into())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_verify_inputs(config: &B5NativeQualificationConfig) -> Result<(), String> {
        use crate::transcription::protocol::{MODEL_BYTES, MODEL_SHA256};

        b5_require(
            config.model.byte_length == MODEL_BYTES && config.model.sha256 == MODEL_SHA256,
            "the configured model is not the production pinned model",
        )?;
        b5_verify_pin(&config.model, MODEL_BYTES)?;
        let speech = B5FilePin {
            path: config.speech_pcm.path.clone(),
            byte_length: config.speech_pcm.byte_length,
            sha256: config.speech_pcm.sha256.clone(),
        };
        b5_verify_pin(&speech, 16 * 1024 * 1024)?;
        b5_verify_pin(&config.sidecar, 32 * 1024 * 1024)?;
        b5_verify_pin(&config.ffmpeg, 64 * 1024 * 1024)?;
        if let Some(fixture_flv) = &config.fixture_flv {
            b5_verify_pin(fixture_flv, 64 * 1024 * 1024)?;
        }
        b5_verify_pin(&config.model_manifest, 1024 * 1024)?;
        b5_verify_pin(&config.model_license, 1024 * 1024)?;
        for receipt in &config.provenance_receipts {
            b5_verify_pin(receipt, 1024 * 1024)?;
        }
        b5_require(
            b5_private_mode(&config.sidecar.path)? & 0o111 != 0,
            "the configured sidecar is not executable",
        )?;
        b5_require(
            b5_private_mode(&config.ffmpeg.path)? & 0o111 != 0,
            "the configured fixture ffmpeg is not executable",
        )
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_run_native_vertical_slice(
        config: &B5NativeQualificationConfig,
        run_root: &Path,
        closeout: &mut B5NativeCloseout,
    ) -> Result<(), String> {
        use crate::transcription::protocol::{
            ADAPTER_VERSION, CHUNK_POLICY_ID, CHUNK_POLICY_VERSION, MODEL_ARTIFACT, MODEL_BYTES,
            MODEL_ID, MODEL_SHA256, RUNTIME_NAME, RUNTIME_REVISION, RUNTIME_VERSION,
            WORD_GROUPING_VERSION,
        };
        use crate::transcription::storage::{
            load_owned_transcript_artifact, owned_transcript_paths, LiveTranscriptAttempt,
        };

        closeout.stage = "verifying-inputs".into();
        b5_verify_inputs(config)?;
        closeout.input_hashes_verified = true;

        let test_binary = std::env::current_exe()
            .map_err(|error| format!("could not identify the test binary: {error}"))?;
        let (_, test_binary_sha256) = b5_hash_file(&test_binary, 512 * 1024 * 1024)?;
        closeout.test_binary_path = test_binary;
        closeout.test_binary_sha256 = test_binary_sha256;

        let app_data = run_root.join("app-data");
        let media_dir = run_root.join("media");
        let receipts_dir = run_root.join("receipts");
        let app = crate::AppState::new(app_data.clone());
        let backend_sidecar = app.transcription.sidecar_path().to_path_buf();
        let (_, backend_sidecar_sha256) =
            b5_hash_file(&backend_sidecar, config.sidecar.byte_length)?;
        closeout.backend_sidecar_path = backend_sidecar.clone();
        closeout.backend_sidecar_sha256 = backend_sidecar_sha256.clone();
        closeout.backend_sidecar_matches_config = backend_sidecar == config.sidecar.path
            && backend_sidecar_sha256 == config.sidecar.sha256;
        b5_require(
            closeout.backend_sidecar_matches_config,
            "the fixed backend sidecar resolver did not match the configured qualified sidecar",
        )?;
        ensure_runtime_available(&backend_sidecar)
            .map_err(|error| format!("runtime availability failed: {}", error.code))?;

        closeout.stage = "importing-model".into();
        let import_cancel = super::super::extraction::CancelToken::new();
        let imported = import_pinned_model(&app_data, &config.model.path, &import_cancel)
            .map_err(|error| format!("pinned model import failed: {error}"))?;
        closeout.model_import_status = Some(
            match imported.status {
                ModelImportStatus::Installed => "installed",
                ModelImportStatus::AlreadyInstalled => "already-installed",
            }
            .into(),
        );
        b5_require(
            imported.installation.model_id == MODEL_ID
                && imported.installation.artifact_name == MODEL_ARTIFACT
                && imported.installation.byte_length == MODEL_BYTES
                && imported.installation.sha256 == MODEL_SHA256,
            "the imported installation identity drifted from the production pin",
        )?;
        let mut installed_entries = fs::read_dir(imported.installation.directory())
            .map_err(|error| error.to_string())?
            .map(|entry| entry.map(|entry| entry.file_name().to_string_lossy().into_owned()))
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        installed_entries.sort();
        let mut expected_entries = vec![
            imported.installation.artifact_name.clone(),
            imported
                .installation
                .manifest_path()
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or_else(|| "installed manifest has no UTF-8 file name".to_string())?
                .to_string(),
            imported
                .installation
                .license_path()
                .file_name()
                .and_then(OsStr::to_str)
                .ok_or_else(|| "installed license has no UTF-8 file name".to_string())?
                .to_string(),
        ];
        expected_entries.sort();
        b5_require(
            installed_entries == expected_entries,
            "the installed model directory did not contain exactly three canonical entries",
        )?;
        b5_require(
            b5_private_mode(imported.installation.directory())? == 0o700
                && b5_private_mode(imported.installation.model_path())? == 0o600
                && b5_private_mode(imported.installation.manifest_path())? == 0o600
                && b5_private_mode(imported.installation.license_path())? == 0o600,
            "the private model installation modes drifted",
        )?;
        let (_, installed_manifest_sha256) =
            b5_hash_file(imported.installation.manifest_path(), 1024 * 1024)?;
        let (_, installed_license_sha256) =
            b5_hash_file(imported.installation.license_path(), 1024 * 1024)?;
        b5_require(
            installed_manifest_sha256 == config.model_manifest.sha256
                && installed_license_sha256 == config.model_license.sha256,
            "the installed manifest or license differs from the configured canonical input",
        )?;

        let generated_flv = if let Some(pin) = &config.fixture_flv {
            closeout.stage = "verifying-pinned-fixture".into();
            b5_verify_pin(pin, 64 * 1024 * 1024)?;
            pin.path.clone()
        } else {
            closeout.stage = "generating-fixture".into();
            let generated_flv = media_dir.join("synthetic-speech.flv");
            let fixture_stderr = receipts_dir.join("fixture-ffmpeg.stderr");
            b5_generate_flv(
                &config.ffmpeg.path,
                &config.speech_pcm.path,
                &generated_flv,
                &fixture_stderr,
            )?;
            generated_flv
        };
        let (generated_flv_bytes, generated_flv_sha256) =
            b5_hash_file(&generated_flv, 64 * 1024 * 1024)?;
        let fixture = b5_parse_generated_flv(&generated_flv)?;
        let duration_ms = fixture
            .aac_frame_count
            .checked_mul(1024)
            .and_then(|samples| samples.checked_mul(1000))
            .map(|numerator| numerator / 48_000)
            .ok_or_else(|| "AAC-derived fixture duration overflowed".to_string())?;
        b5_require(duration_ms > 0, "the generated fixture duration was zero")?;
        let duration_u32 = u32::try_from(duration_ms)
            .map_err(|_| "the generated fixture duration exceeds u32 milliseconds".to_string())?;
        b5_require(
            fixture.max_audio_timestamp_ms.abs_diff(duration_u32) <= 100
                && fixture.max_video_timestamp_ms <= duration_u32.saturating_add(100),
            "generated FLV timestamps are skewed from the AAC-frame-derived duration",
        )?;
        closeout.generated_flv_sha256 = Some(generated_flv_sha256.clone());
        closeout.generated_flv_bytes = Some(generated_flv_bytes);
        closeout.video_packet_count = Some(fixture.video_packet_count);
        closeout.aac_frame_count = Some(fixture.aac_frame_count);

        closeout.stage = "persisting-generated-spool".into();
        let source_id = SourceId::mint().map_err(|error| error.to_string())?;
        let seq = 1_u64;
        let epoch_id = 0_u32;
        let epoch = CodecEpoch::from_headers(
            epoch_id,
            Some(&fixture.avc_header),
            Some(&fixture.aac_header),
        );
        let mut gop = Gop::new(
            Duration::ZERO,
            Duration::ZERO,
            Duration::from_millis(duration_ms),
        );
        gop.frames = fixture.frames.clone();
        let spool_path = app_data
            .join("spool")
            .join(format!("session-b5-{}.gopspool", source_id.to_hex()));
        let mut spool = GopSpool::create_with_source(&spool_path, source_id)
            .map_err(|error| format!("could not create qualification spool: {error}"))?;
        spool
            .append_evidenced_from_source(seq, epoch_id, &gop, &epoch, source_id)
            .map_err(|error| format!("could not append qualification GOP: {error}"))?;
        spool
            .flush_codec_sidecar()
            .map_err(|error| format!("could not flush qualification codec evidence: {error}"))?;
        drop(spool);
        let (spool_bytes, spool_sha256) = b5_hash_file(&spool_path, 64 * 1024 * 1024)?;
        let spool_sidecar_path = crate::spool::sidecar_path(&spool_path);
        let (spool_sidecar_bytes, spool_sidecar_sha256) =
            b5_hash_file(&spool_sidecar_path, 1024 * 1024)?;
        let reopened_spool = GopSpool::open(&spool_path)
            .map_err(|error| format!("could not reopen qualification spool: {error}"))?;
        b5_require(
            reopened_spool.source_id() == Some(source_id)
                && reopened_spool.gop_count() == 1
                && reopened_spool.max_seq() == Some(seq),
            "reopened spool did not retain the exact generated GOP authority",
        )?;
        b5_require(
            app.buffer.len() == 0,
            "the qualification ring was not empty",
        )?;
        app.archived_spools
            .lock()
            .map_err(|_| "archived spool registry was poisoned".to_string())?
            .push(reopened_spool);

        closeout.stage = "persisting-owner".into();
        let take_ref = TakeRef {
            project: 1,
            segment: 10,
            take: 20,
        };
        let take_ownership_id = TakeOwnershipId::mint().map_err(|error| error.to_string())?;
        let now = chrono::Utc::now().to_rfc3339();
        let mut project = crate::project_commands::empty_project();
        project.id = take_ref.project;
        project.name = "B5 generated native qualification".into();
        project.segments = vec![Segment {
            id: take_ref.segment,
            label: None,
            takes: vec![Take {
                id: take_ref.take,
                segment_id: take_ref.segment,
                state: TakeState::Active,
                duration_ms,
                buffer_range: BufferRange {
                    first_gop_index: seq,
                    last_gop_index: seq,
                    start_timestamp_ms: 0,
                    end_timestamp_ms: duration_ms,
                },
                markers: vec![],
                notes: vec![],
                tags: vec![],
                moved_from: None,
                recorded_at: now.clone(),
                modified_at: now.clone(),
                press_started_ms: None,
                press_ended_ms: None,
                discarded_running: false,
                media_source_id: Some(source_id.to_hex()),
                media_generation: Some(1),
                take_ownership_id: Some(take_ownership_id.clone()),
            }],
            notes: vec![],
            tags: vec![],
            order: 0,
            created_at: now.clone(),
            modified_at: now,
        }];
        let project_dir = crate::project_commands::project_dir_for(&app_data, take_ref.project);
        crate::storage::save_project(&project_dir, &project)
            .map_err(|error| format!("could not persist qualification Project: {error:?}"))?;
        crate::project_commands::write_last_project_id(&app_data, take_ref.project);
        *app.project
            .write()
            .map_err(|_| "qualification Project lock was poisoned".to_string())? = project;
        *app.current_project_dir
            .lock()
            .map_err(|_| "qualification project-directory lock was poisoned".to_string())? =
            Some(project_dir.clone());
        let persisted_project = crate::storage::load_project(&project_dir).map_err(|error| {
            format!("could not reload persisted qualification Project: {error:?}")
        })?;
        let persisted_owner = persisted_project.segments[0].takes[0]
            .take_ownership_id
            .as_ref();
        b5_require(
            persisted_owner == Some(&take_ownership_id),
            "the take owner was not durable before admission",
        )?;

        closeout.stage = "admitting".into();
        let sink = RecordingSink::default();
        let publication = admit_transcription(&app, take_ref.clone(), &take_ownership_id, &sink)
            .map_err(|failure| format!("admission failed: {}", failure.error.code))?;
        b5_require(
            publication.payload.status == TranscriptStatus::Pending
                && publication.payload.phase == Some(TranscriptPhase::Queued),
            "admission did not publish the durable queued state",
        )?;
        let job = match publication.action {
            Some(JobAction::Run(job)) => job,
            Some(JobAction::Terminal(_, failure)) => {
                return Err(format!("admission unexpectedly terminal: {}", failure.code))
            }
            None => return Err("admission returned no production action".to_string()),
        };
        let queued_status = read_owned_transcript_status(
            &project_dir,
            &take_ref.take.to_string(),
            &take_ownership_id,
        )
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "queued status was not durable before the run action".to_string())?;
        b5_require(
            queued_status.take_ownership_id.as_ref() == Some(&take_ownership_id)
                && queued_status.generation == job.identity.generation
                && queued_status.status == TranscriptStatus::Pending
                && queued_status.phase == Some(TranscriptPhase::Queued)
                && queued_status.active_run_id.as_ref() == Some(&job.identity.run_id),
            "durable queued status identity did not match the admitted job",
        )?;
        closeout.source_id = Some(source_id.to_hex());
        closeout.take_ownership_id = Some(take_ownership_id.as_str().to_string());
        closeout.media_revision = Some(job.frozen.media_revision.clone());
        closeout.generation = Some(job.identity.generation);
        closeout.active_run_id = Some(job.identity.run_id.clone());

        let (fixture_origin, ffmpeg_argv) = if config.fixture_flv.is_some() {
            ("pinned-fixture-preflight", serde_json::Value::Null)
        } else {
            (
                "generated-in-native-run",
                serde_json::json!([
                    "-nostdin",
                    "-hide_banner",
                    "-nostats",
                    "-loglevel",
                    "error",
                    "-f",
                    "s16le",
                    "-ar",
                    "16000",
                    "-ac",
                    "1",
                    "-i",
                    "<speechPcm>",
                    "-f",
                    "lavfi",
                    "-i",
                    "color=c=black:s=64x64:r=30",
                    "-shortest",
                    "-map",
                    "1:v:0",
                    "-map",
                    "0:a:0",
                    "-c:v",
                    "libopenh264",
                    "-profile:v",
                    "constrained_baseline",
                    "-g",
                    "10000",
                    "-bf",
                    "0",
                    "-pix_fmt",
                    "yuv420p",
                    "-c:a",
                    "aac",
                    "-profile:a",
                    "aac_low",
                    "-ar",
                    "48000",
                    "-ac",
                    "1",
                    "-b:a",
                    "96k",
                    "-f",
                    "flv",
                    "-n",
                    "<generatedFlv>"
                ]),
            )
        };
        let fixture_manifest = serde_json::json!({
            "schemaVersion": 1,
            "syntheticOnly": true,
            "speechPcmSha256": config.speech_pcm.sha256.clone(),
            "fixtureOrigin": fixture_origin,
            "fixtureFlvPath": generated_flv,
            "generatedFlvSha256": generated_flv_sha256.clone(),
            "avcSequenceHeaderSha256": b5_sha256_bytes(&fixture.avc_header),
            "aacSequenceHeaderSha256": b5_sha256_bytes(&fixture.aac_header),
            "spoolPayload": {
                "path": spool_path,
                "byteLength": spool_bytes.to_string(),
                "sha256": spool_sha256,
            },
            "spoolCodecSidecar": {
                "path": spool_sidecar_path,
                "byteLength": spool_sidecar_bytes.to_string(),
                "sha256": spool_sidecar_sha256,
            },
            "sourceId": source_id.to_hex(),
            "firstSeq": seq.to_string(),
            "lastSeq": seq.to_string(),
            "mediaGeneration": "1",
            "durationMs": duration_ms.to_string(),
            "takeOwnershipId": take_ownership_id.as_str(),
            "mediaRevision": job.frozen.media_revision.clone(),
            "ffmpegArgv": ffmpeg_argv,
        });
        b5_write_json_new(
            &receipts_dir.join("generated-fixture-manifest.json"),
            &fixture_manifest,
        )?;

        closeout.stage = "running-production-pipeline".into();
        let observer = observe_qualification_child(&backend_sidecar)?;
        let engine = SidecarEngine::new(backend_sidecar.clone());
        let pipeline = run_pipeline_with(
            &app,
            &app.transcription,
            &job,
            &engine,
            &sink,
            &verify_pinned_model,
            DecoderProgram::default(),
            DiskProbeProgram::default(),
        );
        let lifecycle = observer.snapshot()?;
        drop(observer);
        closeout.lifecycle = Some(lifecycle.clone());
        let outcome = pipeline.map_err(|failure| {
            format!(
                "production pipeline failed (commit_claimed={}): {}: {}",
                failure.commit_claimed, failure.failure.code, failure.failure.message
            )
        })?;
        b5_require(
            outcome.warnings.is_empty(),
            "the production artifact install returned an advisory warning",
        )?;
        publish_success(&sink, &app.transcription, &job);
        b5_require(
            app.transcription
                .complete(&job.identity)
                .map_err(|error| error.to_string())?
                .is_none(),
            "the single qualification job unexpectedly promoted another action",
        )?;
        b5_require(
            lifecycle.spawn_count == 1
                && lifecycle.pid.is_some()
                && lifecycle.reap_count == 1
                && lifecycle.stdout_eof
                && lifecycle.stderr_eof,
            format!(
                "sidecar lifecycle evidence was not exactly-one and fully reaped: {lifecycle:?}"
            ),
        )?;
        let sidecar_pid = lifecycle.pid.expect("checked above");
        b5_require(
            !PathBuf::from(format!("/proc/{sidecar_pid}")).exists(),
            "the directly observed sidecar PID still exists after pipeline return",
        )?;

        closeout.stage = "validating-installed-evidence".into();
        let loaded = load_owned_transcript_artifact(
            &project_dir,
            &take_ref.take.to_string(),
            &take_ownership_id,
        )
        .map_err(|error| error.to_string())?;
        b5_require(
            loaded.source == TranscriptArtifactSource::Active && loaded.recovery_reason.is_none(),
            "owner-bound load did not return the active artifact cleanly",
        )?;
        let artifact = &loaded.artifact;
        validate_transcript_artifact(artifact).map_err(|error| error.to_string())?;
        b5_require(
            artifact.take_ownership_id.as_ref() == Some(&take_ownership_id)
                && artifact.media_revision == job.frozen.media_revision
                && artifact.run_id == job.identity.run_id,
            "installed artifact identity did not match the persisted owner and admitted revision",
        )?;
        b5_require(
            !artifact.words.is_empty()
                && artifact
                    .words
                    .iter()
                    .all(|word| word.start_ms < word.end_ms && !word.text.trim().is_empty())
                && artifact
                    .words
                    .windows(2)
                    .all(|pair| pair[0].end_ms <= pair[1].start_ms),
            "native words were empty, unordered, overlapping, or malformed",
        )?;
        b5_require(
            artifact.timing_qualification.kind == TimingQualificationKind::ApproximateNavigation
                && artifact.timing_qualification.authorizes_navigation()
                && !artifact.timing_qualification.authorizes_precision_edits()
                && !artifact.engine.precision_edits_authorized,
            "timing evidence exceeded approximate-navigation authority",
        )?;
        let timing_basis = artifact
            .timing_qualification
            .basis
            .as_ref()
            .ok_or_else(|| "approximate navigation lacked its assumption basis".to_string())?;
        b5_require(
            timing_basis.measured_configuration_source_rate_hz == 48_000
                && timing_basis.measured_configuration_encoder == "ffmpeg-aac"
                && timing_basis.assumed_priming_source_samples == 1024
                && !timing_basis.cited_delay_examples.is_empty(),
            "the persisted timing qualification did not retain the measured profile and explicit assumption",
        )?;
        b5_require(
            artifact.engine.runtime_name == RUNTIME_NAME
                && artifact.engine.runtime_version == RUNTIME_VERSION
                && artifact.engine.runtime_revision == RUNTIME_REVISION
                && artifact.engine.adapter_version == ADAPTER_VERSION
                && artifact.engine.word_grouping_version == WORD_GROUPING_VERSION
                && artifact.engine.chunk_policy.as_ref()
                    == Some(&TranscriptPolicyIdentity {
                        id: CHUNK_POLICY_ID.into(),
                        version: CHUNK_POLICY_VERSION,
                    }),
            "native engine provenance drifted from the accepted B4 production identity",
        )?;
        b5_require(
            artifact.model.model_id == MODEL_ID
                && artifact.model.artifact_name == MODEL_ARTIFACT
                && artifact.model.byte_length == MODEL_BYTES
                && artifact.model.sha256 == MODEL_SHA256
                && artifact.model.license == "CC-BY-4.0",
            "artifact model provenance drifted from the exact pinned installation",
        )?;

        let durable_status = read_owned_transcript_status(
            &project_dir,
            &take_ref.take.to_string(),
            &take_ownership_id,
        )
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "successful status was not durable".to_string())?;
        let in_memory_status = app
            .transcription
            .current_payload(&take_ownership_id)
            .map_err(|error| error.to_string())?
            .ok_or_else(|| "successful status was absent from the coordinator".to_string())?;
        b5_require(
            durable_status.take_ownership_id.as_ref() == Some(&take_ownership_id)
                && durable_status.generation == job.identity.generation
                && durable_status.status == TranscriptStatus::Ok
                && durable_status.active_run_id.as_ref() == Some(&job.identity.run_id)
                && durable_status.artifact_schema_version == Some(TRANSCRIPT_SCHEMA_VERSION)
                && in_memory_status.status == TranscriptStatus::Ok
                && in_memory_status.generation == job.identity.generation
                && in_memory_status.active_run_id.as_ref() == Some(&job.identity.run_id),
            "durable and coordinator success status were not one coherent attempt",
        )?;

        let paths =
            owned_transcript_paths(&project_dir, &take_ref.take.to_string(), &take_ownership_id)
                .map_err(|error| error.to_string())?;
        b5_require(
            b5_private_mode(&paths.directory)? == 0o700
                && b5_private_mode(&paths.active)? == 0o600
                && b5_private_mode(&paths.status)? == 0o600
                && !paths.backup.exists(),
            "owner-qualified transcript storage modes or file set drifted",
        )?;
        let has_install_temp = fs::read_dir(&paths.directory)
            .map_err(|error| error.to_string())?
            .filter_map(Result::ok)
            .any(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".transcript-tmp.")
            });
        b5_require(
            !has_install_temp,
            "an owned install temp remained after success",
        )?;
        let artifact_bytes = fs::read(&paths.active).map_err(|error| error.to_string())?;
        let status_bytes = fs::read(&paths.status).map_err(|error| error.to_string())?;
        let artifact_sha256 = b5_sha256_bytes(&artifact_bytes);
        let status_sha256 = b5_sha256_bytes(&status_bytes);
        closeout.artifact_sha256 = Some(artifact_sha256.clone());
        closeout.status_sha256 = Some(status_sha256.clone());
        closeout.artifact_validated = true;

        let events = sink
            .events
            .lock()
            .map_err(|_| "event sink was poisoned".to_string())?
            .clone();
        b5_verify_event_contract(&events, &job)?;

        closeout.stage = "recovering-abandoned-temp".into();
        let abandoned_generation = job
            .identity
            .generation
            .checked_add(1)
            .ok_or_else(|| "abandoned recovery generation overflowed".to_string())?;
        let abandoned = LiveTranscriptAttempt::new(
            take_ref.take.to_string(),
            take_ownership_id.clone(),
            abandoned_generation,
        )
        .map_err(|error| error.to_string())?;
        let abandoned_path = paths.directory.join(format!(
            ".transcript-tmp.{}.artifact.1.tmp",
            abandoned.owner_token
        ));
        let mut abandoned_options = OpenOptions::new();
        abandoned_options.write(true).create_new(true).mode(0o600);
        abandoned_options
            .open(&abandoned_path)
            .and_then(|mut file| {
                file.write_all(b"{}")?;
                file.sync_all()
            })
            .map_err(|error| error.to_string())?;
        recover_project_storage(&project_dir);
        closeout.recovery_invoked = true;
        let artifact_after_recovery = fs::read(&paths.active).map_err(|error| error.to_string())?;
        let status_after_recovery = fs::read(&paths.status).map_err(|error| error.to_string())?;
        closeout.recovery_preserved_artifact = !abandoned_path.exists()
            && artifact_after_recovery == artifact_bytes
            && status_after_recovery == status_bytes;
        b5_require(
            closeout.recovery_preserved_artifact,
            "production recovery did not remove only the abandoned temp while preserving active evidence",
        )?;

        closeout.stage = "reopening-production-state".into();
        drop(loaded);
        drop(app);
        let reopened = crate::AppState::new(app_data.clone());
        let boot_project = reopened
            .project
            .read()
            .map_err(|_| "reopened Project lock was poisoned".to_string())?
            .clone();
        closeout.reopen_loaded_expected_project = boot_project.id == take_ref.project;
        closeout.reopen_loaded_expected_spool = reopened
            .archived_spools
            .lock()
            .map_err(|_| "reopened spool registry was poisoned".to_string())?
            .iter()
            .any(|spool| {
                spool.source_id() == Some(source_id)
                    && spool.gop_count() == 1
                    && spool.max_seq() == Some(seq)
            });
        b5_require(
            closeout.reopen_loaded_expected_project && closeout.reopen_loaded_expected_spool,
            "startup did not reopen the persisted Project and generated spool",
        )?;

        let switch_target = crate::project_commands::create_project_impl(
            &reopened,
            "B5 qualification reopen switch target",
        )?;
        b5_require(
            switch_target.id != take_ref.project,
            "production project switch target reused the qualification project id",
        )?;
        let reopened_project =
            crate::project_commands::open_project_impl(&reopened, take_ref.project)?;
        recover_project_storage(&project_dir);
        let reopened_take = reopened_project
            .segments
            .iter()
            .find(|segment| segment.id == take_ref.segment)
            .and_then(|segment| segment.takes.iter().find(|take| take.id == take_ref.take))
            .ok_or_else(|| "production reopen lost the qualification take".to_string())?;
        closeout.reopen_loaded_same_owner =
            reopened_take.take_ownership_id.as_ref() == Some(&take_ownership_id);
        let reopened_artifact = load_owned_transcript_artifact(
            &project_dir,
            &take_ref.take.to_string(),
            &take_ownership_id,
        )
        .map_err(|error| error.to_string())?;
        let reopened_status = read_owned_transcript_status(
            &project_dir,
            &take_ref.take.to_string(),
            &take_ownership_id,
        )
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "production reopen lost the qualification status".to_string())?;
        closeout.reopen_loaded_same_artifact = reopened_artifact.source
            == TranscriptArtifactSource::Active
            && reopened_artifact.recovery_reason.is_none()
            && reopened_artifact.artifact.take_ownership_id.as_ref() == Some(&take_ownership_id)
            && reopened_artifact.artifact.run_id == job.identity.run_id
            && reopened_artifact.artifact.media_revision == job.frozen.media_revision
            && reopened_status.take_ownership_id.as_ref() == Some(&take_ownership_id)
            && reopened_status.generation == job.identity.generation
            && reopened_status.active_run_id.as_ref() == Some(&job.identity.run_id)
            && reopened_status.status == TranscriptStatus::Ok
            && b5_sha256_bytes(&fs::read(&paths.active).map_err(|error| error.to_string())?)
                == artifact_sha256
            && b5_sha256_bytes(&fs::read(&paths.status).map_err(|error| error.to_string())?)
                == status_sha256;
        b5_require(
            closeout.reopen_loaded_same_owner && closeout.reopen_loaded_same_artifact,
            "owner-bound evidence did not survive startup plus a real production project reopen",
        )?;
        validate_transcript_artifact(&reopened_artifact.artifact)
            .map_err(|error| error.to_string())?;

        closeout.stage = "complete".into();
        Ok(())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_expected_fixture_remux_argv(
        config: &B5FixtureRemuxConfig,
    ) -> Result<Vec<Vec<String>>, String> {
        let text = |path: &Path| {
            path.to_str()
                .map(str::to_string)
                .ok_or_else(|| "fixture remux path is not UTF-8".to_string())
        };
        let ffmpeg = text(&config.ffmpeg.path)?;
        let original = text(&config.original_flv.path)?;
        let adts = text(&config.intermediate_adts.path)?;
        let remuxed = text(&config.remuxed_flv.path)?;
        Ok(vec![
            vec![
                ffmpeg.clone(),
                "-nostdin".into(),
                "-hide_banner".into(),
                "-nostats".into(),
                "-loglevel".into(),
                "error".into(),
                "-i".into(),
                original.clone(),
                "-map".into(),
                "0:a:0".into(),
                "-c:a".into(),
                "copy".into(),
                "-f".into(),
                "adts".into(),
                "-n".into(),
                adts.clone(),
            ],
            vec![
                ffmpeg,
                "-nostdin".into(),
                "-hide_banner".into(),
                "-nostats".into(),
                "-loglevel".into(),
                "error".into(),
                "-i".into(),
                original,
                "-i".into(),
                adts,
                "-map".into(),
                "0:v:0".into(),
                "-map".into(),
                "1:a:0".into(),
                "-c".into(),
                "copy".into(),
                "-bsf:a".into(),
                "aac_adtstoasc".into(),
                "-f".into(),
                "flv".into(),
                "-n".into(),
                remuxed,
            ],
        ])
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_run_fixture_remux_validation(
        config: &B5FixtureRemuxConfig,
        closeout: &mut B5FixtureRemuxCloseout,
    ) -> Result<(), String> {
        const APPROVED_PCM_SHA256: &str =
            "36d9eb5a4dda7dcf059bfd8b57c0a921ae115bc21f9a3562f426922d080a63b9";
        const ORIGINAL_FLV_SHA256: &str =
            "d0cc23944f09b66493626af83ef95c1362ec0bb1ff9ce6a95a64aa11898c4b4c";

        closeout.stage = "verifying-remux-inputs".into();
        b5_require(
            config.synthetic_pcm_sha256 == APPROVED_PCM_SHA256,
            "fixture remux config lost the approved synthetic PCM provenance",
        )?;
        b5_require(
            config.original_flv.byte_length == 242_860
                && config.original_flv.sha256 == ORIGINAL_FLV_SHA256,
            "fixture remux source is not the retained preflight FLV",
        )?;
        b5_verify_pin(&config.original_flv, 64 * 1024 * 1024)?;
        b5_verify_pin(&config.intermediate_adts, 64 * 1024 * 1024)?;
        b5_verify_pin(&config.remuxed_flv, 64 * 1024 * 1024)?;
        b5_verify_pin(&config.ffmpeg, 64 * 1024 * 1024)?;
        b5_verify_pin(&config.source_preflight_receipt, 1024 * 1024)?;
        b5_require(
            config.intermediate_adts.path.starts_with(&config.run_root)
                && config.remuxed_flv.path.starts_with(&config.run_root)
                && b5_private_mode(&config.run_root)? == 0o700
                && b5_private_mode(&config.intermediate_adts.path)? == 0o600
                && b5_private_mode(&config.remuxed_flv.path)? == 0o600
                && b5_private_mode(&config.ffmpeg.path)? & 0o111 != 0,
            "fixture remux paths or modes are outside the private pinned contract",
        )?;
        b5_require(
            config.remux_argv == b5_expected_fixture_remux_argv(config)?,
            "fixture remux argv differs from the two approved copy operations",
        )?;
        closeout.input_hashes_verified = true;
        closeout.original_flv_sha256 = config.original_flv.sha256.clone();
        closeout.original_flv_bytes = config.original_flv.byte_length;
        closeout.remuxed_flv_sha256 = config.remuxed_flv.sha256.clone();
        closeout.remuxed_flv_bytes = config.remuxed_flv.byte_length;
        closeout.ffmpeg_copy_remux_count = 2;

        closeout.stage = "running-parser-regressions".into();
        b5_fixture_parser_accepts_legal_eos_after_later_audio();
        b5_fixture_parser_rejects_actual_video_timestamp_regression();
        b5_fixture_parser_accepts_one_leading_empty_aac_initialization();
        b5_fixture_parser_rejects_invalid_aac_initialization_sequences();
        b5_fixture_parser_rejects_sole_extended_aac_configuration();
        b5_fixture_timestamp_math_accepts_standard_nearest_millisecond_rescale();
        b5_fixture_timestamp_math_rejects_corruption_gap_and_two_ms_delta();
        closeout.parser_regressions_passed = true;

        closeout.stage = "parsing-original-and-remuxed-fixtures".into();
        let original = b5_parse_generated_flv_structure(&config.original_flv.path)?;
        let remuxed = b5_parse_generated_flv(&config.remuxed_flv.path)?;
        closeout.original_tag_count = Some(original.tag_count);
        closeout.remuxed_tag_count = Some(remuxed.tag_count);
        closeout.original_metadata_tag_count = Some(original.metadata_tag_count);
        closeout.remuxed_metadata_tag_count = Some(remuxed.metadata_tag_count);
        closeout.original_aac_packet_count = Some(original.aac_frame_count);
        closeout.remuxed_aac_packet_count = Some(remuxed.aac_frame_count);
        closeout.original_video_packet_count = Some(original.video_packet_count);
        closeout.remuxed_video_packet_count = Some(remuxed.video_packet_count);
        closeout.original_keyframe_count = Some(original.keyframe_count);
        closeout.remuxed_keyframe_count = Some(remuxed.keyframe_count);
        closeout.original_aac_sequence_header_count = Some(original.aac_sequence_headers.len());
        closeout.remuxed_aac_sequence_header_count = Some(remuxed.aac_sequence_headers.len());
        closeout.remuxed_aac_preinitialization_placeholder_count =
            Some(remuxed.aac_preinitialization_placeholder_count);
        closeout.original_aac_asc_hex = Some(b5_hex(&original.aac_asc));
        closeout.original_aac_asc_length = Some(original.aac_asc.len());
        closeout.remuxed_aac_asc_hex = Some(b5_hex(&remuxed.aac_asc));
        closeout.remuxed_aac_asc_length = Some(remuxed.aac_asc.len());
        closeout.remuxed_aac_audio_object_type = Some(remuxed.aac_audio_object_type);
        closeout.remuxed_aac_sample_rate_hz = Some(remuxed.aac_sample_rate_hz);
        closeout.remuxed_aac_channels = Some(remuxed.aac_channels);
        closeout.original_max_audio_timestamp_ms = Some(original.max_audio_timestamp_ms);
        closeout.remuxed_max_audio_timestamp_ms = Some(remuxed.max_audio_timestamp_ms);
        closeout.original_max_video_timestamp_ms = Some(original.max_video_timestamp_ms);
        closeout.remuxed_max_video_timestamp_ms = Some(remuxed.max_video_timestamp_ms);

        let original_aac_payload_sha256 = b5_ordered_compressed_payload_sha256(&original, false)?;
        let remuxed_aac_payload_sha256 = b5_ordered_compressed_payload_sha256(&remuxed, false)?;
        let original_video_payload_sha256 = b5_ordered_compressed_payload_sha256(&original, true)?;
        let remuxed_video_payload_sha256 = b5_ordered_compressed_payload_sha256(&remuxed, true)?;
        let original_avc_header_sha256 = b5_sha256_bytes(&original.avc_header);
        let remuxed_avc_header_sha256 = b5_sha256_bytes(&remuxed.avc_header);
        closeout.original_aac_payload_sha256 = Some(original_aac_payload_sha256.clone());
        closeout.remuxed_aac_payload_sha256 = Some(remuxed_aac_payload_sha256.clone());
        closeout.original_video_payload_sha256 = Some(original_video_payload_sha256.clone());
        closeout.remuxed_video_payload_sha256 = Some(remuxed_video_payload_sha256.clone());
        closeout.original_avc_header_sha256 = Some(original_avc_header_sha256.clone());
        closeout.remuxed_avc_header_sha256 = Some(remuxed_avc_header_sha256.clone());
        closeout.aac_payloads_identical = original_aac_payload_sha256 == remuxed_aac_payload_sha256;
        closeout.video_payloads_identical =
            original_video_payload_sha256 == remuxed_video_payload_sha256;
        closeout.avc_config_identical = original_avc_header_sha256 == remuxed_avc_header_sha256;

        let original_audio_timestamps = b5_track_timestamps(&original, false);
        let remuxed_audio_timestamps = b5_track_timestamps(&remuxed, false);
        let original_video_timestamps = b5_track_timestamps(&original, true);
        let remuxed_video_timestamps = b5_track_timestamps(&remuxed, true);
        closeout.original_audio_timestamp_sha256 =
            Some(b5_timestamp_sha256(&original_audio_timestamps));
        closeout.remuxed_audio_timestamp_sha256 =
            Some(b5_timestamp_sha256(&remuxed_audio_timestamps));
        closeout.original_video_timestamp_sha256 =
            Some(b5_timestamp_sha256(&original_video_timestamps));
        closeout.remuxed_video_timestamp_sha256 =
            Some(b5_timestamp_sha256(&remuxed_video_timestamps));
        closeout.audio_timestamps_identical = original_audio_timestamps == remuxed_audio_timestamps;
        closeout.video_timestamps_identical = original_video_timestamps == remuxed_video_timestamps;
        let timestamp_proof = b5_audio_timestamp_rescale_proof(
            &original_audio_timestamps,
            &remuxed_audio_timestamps,
        )?;
        closeout.audio_timestamp_math_valid = true;
        closeout.audio_changed_timestamp_count = Some(timestamp_proof.changed_timestamp_count);
        closeout.audio_maximum_absolute_delta_ms = Some(timestamp_proof.maximum_absolute_delta_ms);
        closeout.audio_original_21ms_interval_count =
            Some(timestamp_proof.original_21ms_interval_count);
        closeout.audio_original_22ms_interval_count =
            Some(timestamp_proof.original_22ms_interval_count);
        closeout.audio_remuxed_21ms_interval_count =
            Some(timestamp_proof.remuxed_21ms_interval_count);
        closeout.audio_remuxed_22ms_interval_count =
            Some(timestamp_proof.remuxed_22ms_interval_count);
        closeout.audio_rounding_rule = Some(
            "AAC frame i has exact time i*1024/48000 seconds; retained source timestamps are floor(i*1024*1000/48000) ms and ADTS remux timestamps are nearest(i*1024*1000/48000) ms, with half rounded upward"
                .into(),
        );

        let original_aac_duration_ms = original
            .aac_frame_count
            .checked_mul(1024)
            .and_then(|samples| samples.checked_mul(1000))
            .map(|numerator| numerator / 48_000)
            .ok_or_else(|| "original AAC duration overflowed".to_string())?;
        let remuxed_aac_duration_ms = remuxed
            .aac_frame_count
            .checked_mul(1024)
            .and_then(|samples| samples.checked_mul(1000))
            .map(|numerator| numerator / 48_000)
            .ok_or_else(|| "remuxed AAC duration overflowed".to_string())?;
        closeout.original_aac_duration_ms = Some(original_aac_duration_ms);
        closeout.remuxed_aac_duration_ms = Some(remuxed_aac_duration_ms);

        closeout.stage = "validating-lossless-remux-identity".into();
        b5_require(
            original.aac_sequence_headers.len() == 1
                && original.aac_preinitialization_placeholder_count == 0
                && original.aac_asc == [0x11, 0x88, 0x56, 0xe5, 0x00]
                && original.aac_frame_count == 800
                && original.video_packet_count == 511
                && original.keyframe_count == 1,
            "retained source fixture facts drifted from the approved preflight receipt",
        )?;
        b5_require(
            remuxed.aac_sequence_headers.len() == 2
                && remuxed.aac_preinitialization_placeholder_count == 1
                && remuxed.aac_asc == [0x11, 0x88]
                && remuxed.aac_audio_object_type == 2
                && remuxed.aac_sample_rate_hz == 48_000
                && remuxed.aac_channels == 1,
            "remuxed fixture did not contain exactly one leading empty initialization and one genuine plain two-byte AAC-LC 48 kHz mono ASC before media",
        )?;
        b5_require(
            remuxed.aac_frame_count == original.aac_frame_count && closeout.aac_payloads_identical,
            "ordered compressed AAC packets changed during copy/remux",
        )?;
        b5_require(
            remuxed.video_packet_count == original.video_packet_count
                && remuxed.keyframe_count == original.keyframe_count
                && closeout.video_payloads_identical
                && closeout.avc_config_identical,
            "AVC packets, configuration, or keyframe identity changed during copy/remux",
        )?;
        b5_require(
            closeout.audio_timestamp_math_valid
                && closeout.video_timestamps_identical
                && original_aac_duration_ms == remuxed_aac_duration_ms
                && original.max_audio_timestamp_ms == remuxed.max_audio_timestamp_ms
                && original.max_video_timestamp_ms == remuxed.max_video_timestamp_ms,
            "per-track timestamp rescaling, video identity, cadence, or duration failed validation",
        )?;

        closeout.stage = "complete".into();
        Ok(())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    fn b5_run_fixture_preflight(
        config: &B5NativeQualificationConfig,
        run_root: &Path,
        closeout: &mut B5FixturePreflightCloseout,
    ) -> Result<(), String> {
        closeout.stage = "verifying-fixture-inputs".into();
        b5_require(
            config.fixture_flv.is_none(),
            "fixture preflight must start from the immutable config without a pinned FLV",
        )?;
        let speech = B5FilePin {
            path: config.speech_pcm.path.clone(),
            byte_length: config.speech_pcm.byte_length,
            sha256: config.speech_pcm.sha256.clone(),
        };
        b5_verify_pin(&speech, 16 * 1024 * 1024)?;
        b5_verify_pin(&config.ffmpeg, 64 * 1024 * 1024)?;
        b5_require(
            b5_private_mode(&config.ffmpeg.path)? & 0o111 != 0,
            "the configured fixture ffmpeg is not executable",
        )?;
        b5_require(
            config.speech_pcm.byte_length % 2 == 0,
            "the pinned s16le PCM length is not sample-aligned",
        )?;
        let speech_pcm_duration_ms = config
            .speech_pcm
            .byte_length
            .checked_div(2)
            .and_then(|samples| samples.checked_mul(1000))
            .map(|numerator| numerator / u64::from(config.speech_pcm.sample_rate_hz))
            .ok_or_else(|| "the pinned PCM duration overflowed".to_string())?;
        b5_require(
            (17_000..=17_100).contains(&speech_pcm_duration_ms),
            "the pinned synthetic PCM is not the approved approximately 17-second input",
        )?;
        closeout.input_hashes_verified = true;
        closeout.speech_pcm_path = config.speech_pcm.path.clone();
        closeout.speech_pcm_sha256 = config.speech_pcm.sha256.clone();
        closeout.speech_pcm_bytes = config.speech_pcm.byte_length;
        closeout.speech_pcm_duration_ms = Some(speech_pcm_duration_ms);
        closeout.ffmpeg_path = config.ffmpeg.path.clone();
        closeout.ffmpeg_sha256 = config.ffmpeg.sha256.clone();
        closeout.ffmpeg_bytes = config.ffmpeg.byte_length;
        closeout.video_profile = "constrained_baseline".into();

        closeout.stage = "encoding-fixture".into();
        let generated_flv = run_root.join("media").join("synthetic-speech.flv");
        let stderr_path = run_root.join("receipts").join("fixture-ffmpeg.stderr");
        closeout.generated_flv_path = generated_flv.clone();
        closeout.ffmpeg_encode_attempt_count = 1;
        b5_generate_flv(
            &config.ffmpeg.path,
            &config.speech_pcm.path,
            &generated_flv,
            &stderr_path,
        )?;
        closeout.ffmpeg_encode_success_count = 1;
        fs::set_permissions(&generated_flv, fs::Permissions::from_mode(0o600))
            .map_err(|error| format!("could not restrict generated FLV: {error}"))?;

        closeout.stage = "parsing-fixture".into();
        let (generated_flv_bytes, generated_flv_sha256) =
            b5_hash_file(&generated_flv, 64 * 1024 * 1024)?;
        closeout.generated_flv_bytes = Some(generated_flv_bytes);
        closeout.generated_flv_sha256 = Some(generated_flv_sha256);
        let fixture = b5_parse_generated_flv_structure(&generated_flv)?;
        closeout.tag_count = Some(fixture.tag_count);
        closeout.metadata_tag_count = Some(fixture.metadata_tag_count);
        closeout.video_packet_count = Some(fixture.video_packet_count);
        closeout.keyframe_count = Some(fixture.keyframe_count);
        closeout.aac_frame_count = Some(fixture.aac_frame_count);
        closeout.max_audio_timestamp_ms = Some(fixture.max_audio_timestamp_ms);
        closeout.max_video_timestamp_ms = Some(fixture.max_video_timestamp_ms);
        closeout.aac_audio_object_type = Some(fixture.aac_audio_object_type);
        closeout.aac_sample_rate_hz = Some(fixture.aac_sample_rate_hz);
        closeout.aac_channels = Some(fixture.aac_channels);
        closeout.aac_asc_hex = Some(b5_hex(&fixture.aac_asc));
        closeout.aac_asc_length = Some(fixture.aac_asc.len());
        closeout.avc_sequence_header_sha256 = Some(b5_sha256_bytes(&fixture.avc_header));
        closeout.aac_sequence_header_sha256 = Some(b5_sha256_bytes(&fixture.aac_header));
        closeout.frame_payload_sha256 = Some(b5_frame_payload_sha256(&fixture.frames)?);
        closeout.source_free_fixture_facts = true;

        closeout.stage = "qualifying-fixture".into();
        b5_require_eligible_flv_fixture(&fixture)?;
        let aac_derived_duration_ms = fixture
            .aac_frame_count
            .checked_mul(1024)
            .and_then(|samples| samples.checked_mul(1000))
            .map(|numerator| numerator / 48_000)
            .ok_or_else(|| "AAC-derived fixture duration overflowed".to_string())?;
        closeout.aac_derived_duration_ms = Some(aac_derived_duration_ms);
        let aac_duration_u32 = u32::try_from(aac_derived_duration_ms)
            .map_err(|_| "AAC-derived fixture duration exceeds u32 milliseconds".to_string())?;
        b5_require(
            aac_derived_duration_ms.abs_diff(speech_pcm_duration_ms) <= 150
                && fixture.max_audio_timestamp_ms.abs_diff(aac_duration_u32) <= 100
                && fixture.max_video_timestamp_ms <= aac_duration_u32.saturating_add(100),
            "generated FLV timestamps or duration drifted from the pinned PCM and AAC frames",
        )?;
        b5_require(
            fixture.tag_count > fixture.metadata_tag_count
                && fixture.video_packet_count > 0
                && fixture.keyframe_count > 0
                && fixture.aac_frame_count > 0
                && b5_private_mode(&generated_flv)? == 0o600,
            "generated FLV lacked private bounded AVC/GOP/video/speech-packet facts",
        )?;

        closeout.stage = "complete".into();
        Ok(())
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    #[ignore = "requires explicit fixture-only config/output opt-in and one authorized encode"]
    fn b5_fixture_only_preflight_with_pinned_inputs() {
        let started = Instant::now();
        let config_path = std::env::var_os(B5_FIXTURE_PREFLIGHT_CONFIG_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                panic!("{B5_FIXTURE_PREFLIGHT_CONFIG_ENV} is required for this ignored test")
            });
        let output_parent = std::env::var_os(B5_FIXTURE_PREFLIGHT_OUTPUT_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                panic!("{B5_FIXTURE_PREFLIGHT_OUTPUT_ENV} is required for this ignored test")
            });
        assert!(config_path.is_absolute(), "fixture config must be absolute");
        assert!(
            output_parent.is_absolute(),
            "fixture preflight output parent must be absolute"
        );
        let (_, config_sha256) =
            b5_hash_file(&config_path, 64 * 1024).expect("fixture config must be hashable");
        let config = b5_read_config(&config_path).expect("fixture config must be valid");
        let run_root =
            b5_prepare_run_root(&output_parent).expect("fixture preflight run root must be new");
        let mut closeout = B5FixturePreflightCloseout {
            schema_version: 1,
            status: "running".into(),
            stage: "created-run-root".into(),
            error: None,
            config_path,
            config_sha256,
            run_root: run_root.clone(),
            qualification_limit: "Fixture-only pinned PCM and FFmpeg identity, one encode, bounded FLV parse, and strict B3 AAC/AVC eligibility. No model source read/hash/import, runtime/Ready, sidecar, spool, project, admission, transcription, or native inference activity.".into(),
            ..B5FixturePreflightCloseout::default()
        };
        let result = b5_run_fixture_preflight(&config, &run_root, &mut closeout);
        closeout.elapsed_ms = u64::try_from(started.elapsed().as_millis()).ok();
        match &result {
            Ok(()) => closeout.status = "passed".into(),
            Err(error) => {
                closeout.status = "failed".into();
                closeout.error = Some(error.clone());
            }
        }
        let closeout_path = run_root
            .join("receipts")
            .join("b5-fixture-preflight-closeout.json");
        b5_write_private_json(&closeout_path, &closeout)
            .expect("fixture preflight closeout receipt must be durable");
        if let Err(error) = result {
            panic!(
                "B5 fixture-only preflight stopped at {}: {error}",
                closeout.stage
            );
        }
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    #[ignore = "requires explicit pins for one separately authorized copy/remux validation"]
    fn b5_fixture_remux_preserves_packets_and_yields_strict_asc() {
        let started = Instant::now();
        let config_path = std::env::var_os(B5_FIXTURE_REMUX_CONFIG_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                panic!("{B5_FIXTURE_REMUX_CONFIG_ENV} is required for this ignored test")
            });
        let receipt_directory = std::env::var_os(B5_FIXTURE_REMUX_RECEIPT_DIR_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| {
                panic!("{B5_FIXTURE_REMUX_RECEIPT_DIR_ENV} is required for this ignored test")
            });
        assert!(
            config_path.is_absolute(),
            "fixture remux config must be absolute"
        );
        assert!(
            receipt_directory.is_absolute(),
            "fixture remux receipt directory must be absolute"
        );
        let (_, config_sha256) =
            b5_hash_file(&config_path, 64 * 1024).expect("fixture remux config must be hashable");
        let config =
            b5_read_fixture_remux_config(&config_path).expect("fixture remux config must be valid");
        assert!(
            !receipt_directory.starts_with(&config.run_root),
            "fixture remux receipt directory must not reuse the immutable input run root"
        );
        let receipt_metadata = fs::symlink_metadata(&receipt_directory)
            .expect("fixture remux receipt directory must be preallocated");
        assert!(
            receipt_metadata.is_dir()
                && !receipt_metadata.file_type().is_symlink()
                && b5_private_mode(&receipt_directory).ok() == Some(0o700),
            "fixture remux receipt directory must be a private real directory"
        );
        let reservation_path = receipt_directory.join("reservation.json");
        b5_hash_file(&reservation_path, 64 * 1024)
            .expect("fixture remux reservation must be a bounded regular file");
        assert_eq!(
            b5_private_mode(&reservation_path).ok(),
            Some(0o600),
            "fixture remux reservation must be private"
        );
        let closeout_path = receipt_directory.join("b5-fixture-final-validation-closeout.json");
        assert!(
            matches!(
                fs::symlink_metadata(&closeout_path),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound
            ),
            "fixture remux closeout path must be unused"
        );
        let mut closeout = B5FixtureRemuxCloseout {
            schema_version: 3,
            status: "running".into(),
            stage: "reading-config".into(),
            error: None,
            config_path,
            config_sha256,
            input_run_root: config.run_root.clone(),
            receipt_directory,
            reservation_path,
            closeout_path: closeout_path.clone(),
            ffmpeg_encode_count: 0,
            qualification_limit: "Model-free validation of one retained diagnostic FLV and one retained two-command FFmpeg copy/remux result. Requires exact compressed packet/AVC identity, exactly one leading empty AAC initialization before one genuine two-byte AAC-LC 48 kHz mono ASC and media, exact video timestamps, and fixture-only rational AAC timestamp rescaling from floor to nearest milliseconds with at most 1 ms delta. This is not an ASR timing bound or a product precision claim. No FFmpeg execution, encoder, model source read/hash/import, runtime/Ready, decoder, sidecar, spool, project, admission, production transcription, or inference activity.".into(),
            ..B5FixtureRemuxCloseout::default()
        };
        let validation_result = b5_run_fixture_remux_validation(&config, &mut closeout);
        closeout.elapsed_ms = u64::try_from(started.elapsed().as_millis()).ok();
        match &validation_result {
            Ok(()) => closeout.status = "passed".into(),
            Err(error) => {
                closeout.status = "failed".into();
                closeout.error = Some(error.clone());
            }
        }
        let receipt_result = b5_write_private_json(&closeout_path, &closeout);
        match (validation_result, receipt_result) {
            (Ok(()), Ok(())) => {}
            (Err(validation_error), Ok(())) => panic!(
                "B5 fixture remux validation outcome=failed at {}: {validation_error}; closeout receipt outcome=written",
                closeout.stage
            ),
            (Ok(()), Err(receipt_error)) => panic!(
                "B5 fixture remux validation outcome=passed; closeout receipt outcome=failed: {receipt_error}"
            ),
            (Err(validation_error), Err(receipt_error)) => panic!(
                "B5 fixture remux validation outcome=failed at {}: {validation_error}; closeout receipt outcome=failed: {receipt_error}",
                closeout.stage
            ),
        }
    }

    #[cfg(all(
        feature = "native-transcription",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    #[test]
    #[ignore = "requires an explicit retained-fixture config and separately authorized native run"]
    fn b5_native_vertical_slice_from_generated_spool() {
        let started = Instant::now();
        let config_path = std::env::var_os(B5_NATIVE_CONFIG_ENV)
            .map(PathBuf::from)
            .unwrap_or_else(|| panic!("{B5_NATIVE_CONFIG_ENV} is required for this ignored test"));
        assert!(
            config_path.is_absolute(),
            "qualification config must be absolute"
        );
        let (_, config_sha256) =
            b5_hash_file(&config_path, 64 * 1024).expect("qualification config must be hashable");
        let config = b5_read_config(&config_path).expect("qualification config must be valid");
        let run_root =
            b5_prepare_run_root(&config.output_parent).expect("qualification run root must be new");
        let mut closeout = B5NativeCloseout {
            schema_version: 1,
            status: "running".into(),
            stage: "created-run-root".into(),
            error: None,
            config_path,
            config_sha256,
            run_root: run_root.clone(),
            engine_job_timeout_seconds: 30 * 60,
            qualification_limit: "Direct production admission/coordinator/pipeline/storage/recovery/reopen core only. No desktop IPC, GUI, RTMP socket ingest, OBS, KWin, or transcript-edit precision qualification.".into(),
            ..B5NativeCloseout::default()
        };
        let result = b5_run_native_vertical_slice(&config, &run_root, &mut closeout);
        closeout.elapsed_ms = u64::try_from(started.elapsed().as_millis()).ok();
        match &result {
            Ok(()) => closeout.status = "passed".into(),
            Err(error) => {
                closeout.status = "failed".into();
                closeout.error = Some(error.clone());
            }
        }
        let closeout_path = run_root
            .join("receipts")
            .join("b5-native-vertical-closeout.json");
        let receipt_result = b5_write_private_json(&closeout_path, &closeout);
        match (result, receipt_result) {
            (Ok(()), Ok(())) => {}
            (Err(native_error), Ok(())) => panic!(
                "B5 native qualification outcome=failed at {}: {native_error}; closeout receipt outcome=written",
                closeout.stage
            ),
            (Ok(()), Err(receipt_error)) => panic!(
                "B5 native qualification outcome=passed; closeout receipt outcome=failed: {receipt_error}"
            ),
            (Err(native_error), Err(receipt_error)) => panic!(
                "B5 native qualification outcome=failed at {}: {native_error}; closeout receipt outcome=failed: {receipt_error}",
                closeout.stage
            ),
        }
    }

    #[test]
    fn runtime_status_is_truthful_for_the_compiled_lane() {
        let status = runtime_availability(Path::new("missing-fixed-sidecar"));
        #[cfg(not(feature = "native-transcription"))]
        assert_eq!(status, RuntimeAvailability::NotBuilt);
        #[cfg(all(
            feature = "native-transcription",
            not(all(target_os = "linux", target_arch = "x86_64"))
        ))]
        assert_eq!(status, RuntimeAvailability::UnsupportedRuntime);
        #[cfg(all(
            feature = "native-transcription",
            target_os = "linux",
            target_arch = "x86_64"
        ))]
        assert_eq!(status, RuntimeAvailability::SidecarMissing);
    }
}
