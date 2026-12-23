//! Linux-first project-local storage for transcript artifacts and advisory lifecycle status.

#[cfg(test)]
use super::artifact::TimingQualification;
use super::artifact::{
    validate_transcript_artifact, validate_transcript_status_record, TranscriptArtifact,
    TranscriptFailureSummary, TranscriptStatus, TranscriptStatusRecord,
    TranscriptStatusValidationError, TranscriptValidationError,
};
use crate::types::TakeOwnershipId;
use sha2::{Digest, Sha256};
#[cfg(test)]
use std::cell::Cell;
use std::collections::HashSet;
use std::convert::Infallible;
use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use thiserror::Error;

const TEMP_PREFIX: &str = ".transcript-tmp.";
const TEMP_SUFFIX: &str = ".tmp";
const MAX_TAKE_ID_BYTES: usize = 128;
const OWNED_NAMESPACE: &str = "owned";
static ATTEMPT_NONCE: AtomicU64 = AtomicU64::new(1);
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);
static TRANSCRIPT_STORAGE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TestStorageFault {
    NextStatusWrite,
    PostActiveRenameDirectorySync,
    AdvisoryStatusWrite,
}

#[cfg(test)]
thread_local! {
    static TEST_STORAGE_FAULT: Cell<Option<TestStorageFault>> = const { Cell::new(None) };
}

#[cfg(test)]
fn arm_test_storage_fault(fault: TestStorageFault) {
    TEST_STORAGE_FAULT.with(|slot| {
        assert!(
            slot.replace(Some(fault)).is_none(),
            "test storage fault already armed"
        );
    });
}

#[cfg(test)]
fn take_test_storage_fault(expected: TestStorageFault) -> bool {
    TEST_STORAGE_FAULT.with(|slot| {
        if slot.get() == Some(expected) {
            slot.set(None);
            true
        } else {
            false
        }
    })
}

#[cfg(not(test))]
fn injected_storage_fault(_name: &'static str) -> bool {
    false
}

#[cfg(test)]
fn injected_storage_fault(name: &'static str) -> bool {
    let expected = match name {
        "next-status-write" => TestStorageFault::NextStatusWrite,
        "post-active-rename-directory-sync" => TestStorageFault::PostActiveRenameDirectorySync,
        "advisory-status-write" => TestStorageFault::AdvisoryStatusWrite,
        _ => return false,
    };
    take_test_storage_fault(expected)
}

fn test_fault_error(name: &'static str) -> TranscriptStorageError {
    TranscriptStorageError::Io(std::io::Error::other(format!(
        "injected transcript storage fault: {name}"
    )))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TranscriptPaths {
    pub directory: PathBuf,
    pub active: PathBuf,
    pub backup: PathBuf,
    pub status: PathBuf,
}

/// Runtime ownership evidence used by startup cleanup and interrupted-attempt
/// recovery. The token is unique to one process attempt, not merely one
/// `(take_id, generation)` pair.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct LiveTranscriptAttempt {
    pub take_id: String,
    pub take_ownership_id: TakeOwnershipId,
    pub generation: u64,
    pub owner_token: String,
}

impl LiveTranscriptAttempt {
    pub fn new(
        take_id: impl Into<String>,
        take_ownership_id: TakeOwnershipId,
        generation: u64,
    ) -> Result<Self, TranscriptStorageError> {
        let take_id = take_id.into();
        validate_take_id(&take_id)?;
        Ok(Self {
            owner_token: AttemptOwner::new(&take_id, generation).token,
            take_id,
            take_ownership_id,
            generation,
        })
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct TranscriptStorageOpenReport {
    pub cleaned_temp_files: Vec<PathBuf>,
    pub interrupted_take_ids: Vec<String>,
    pub status_warnings: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TranscriptArtifactSource {
    Active,
    /// A valid backup was returned without mutating or repairing the active path.
    BackupFallback,
}

#[derive(Debug)]
pub struct LoadedTranscriptArtifact {
    pub artifact: TranscriptArtifact,
    pub source: TranscriptArtifactSource,
    pub recovery_reason: Option<TranscriptFailureSummary>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TranscriptInstallWarning {
    /// The artifact is installed and directory-synced. Only advisory status
    /// publication failed, so callers must not retry the artifact install as a
    /// rollback operation.
    StatusWriteFailed { message: String },
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TranscriptInstallOutcome {
    pub warnings: Vec<TranscriptInstallWarning>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TranscriptRepairOutcome {
    AlreadyValid,
    RepairedFromBackup,
}

#[derive(Debug, Error)]
pub enum TranscriptArtifactReadFailure {
    #[error("artifact file is missing: {path:?}")]
    Missing { path: PathBuf },
    #[error("artifact path is a symlink and was not followed: {path:?}")]
    UnsafeSymlink { path: PathBuf },
    #[error("could not read artifact {path:?}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not deserialize artifact {path:?}: {source}")]
    Json {
        path: PathBuf,
        #[source]
        source: serde_json::Error,
    },
    #[error("artifact {path:?} failed validation: {source}")]
    Invalid {
        path: PathBuf,
        #[source]
        source: TranscriptValidationError,
    },
    #[error("artifact {path:?} belongs to take {actual}, expected {expected}")]
    TakeIdMismatch {
        path: PathBuf,
        expected: String,
        actual: String,
    },
    #[error("artifact {path:?} has transcript owner {actual:?}, expected {expected:?}")]
    OwnershipMismatch {
        path: PathBuf,
        expected: Option<String>,
        actual: Option<String>,
    },
}

#[derive(Debug, Error)]
pub enum TranscriptStorageError {
    #[error("invalid transcript take ID {value:?}: {reason}")]
    InvalidTakeId { value: String, reason: &'static str },
    #[error("artifact belongs to take {actual}, expected {expected}")]
    TakeIdMismatch { expected: String, actual: String },
    #[error("transcript record has owner {actual:?}, expected {expected:?}")]
    OwnershipMismatch {
        expected: Option<String>,
        actual: Option<String>,
    },
    #[error("transcript namespace component is a symlink: {path:?}")]
    SymlinkedNamespace { path: PathBuf },
    #[error("transcript storage entry is a symlink and was not followed: {path:?}")]
    SymlinkedStorageEntry { path: PathBuf },
    #[error("transcript namespace component is not a directory: {path:?}")]
    NamespaceNotDirectory { path: PathBuf },
    #[error("resolved transcript path {path:?} escapes namespace {namespace:?}")]
    NamespaceEscape { namespace: PathBuf, path: PathBuf },
    #[error("invalid transcript temp owner token {token:?}")]
    InvalidTempOwnerToken { token: String },
    #[error(
        "stale transcript generation {attempted} cannot replace persisted generation {persisted}"
    )]
    StaleGeneration { attempted: u64, persisted: u64 },
    #[error("transcript storage transaction lock is poisoned")]
    StorageLockPoisoned,
    #[error("transcript storage I/O failed: {0}")]
    Io(#[from] std::io::Error),
    #[error("transcript JSON failed: {0}")]
    Json(#[from] serde_json::Error),
    #[error("transcript artifact failed validation: {0}")]
    Validation(#[from] TranscriptValidationError),
    #[error("transcript status failed validation: {0}")]
    StatusValidation(#[from] TranscriptStatusValidationError),
    #[error("no valid transcript artifact remains; active: {active}; backup: {backup}")]
    NoValidArtifact {
        active: Box<TranscriptArtifactReadFailure>,
        backup: Box<TranscriptArtifactReadFailure>,
    },
}

/// Resolve the durable transcript paths for one take. Existing namespace
/// components are canonicalized and symlinks are rejected. If the namespace
/// does not exist yet, this read-only helper returns the validated lexical path;
/// mutating entry points create and verify it durably before use.
pub fn transcript_paths(
    project_dir: &Path,
    take_id: &str,
) -> Result<TranscriptPaths, TranscriptStorageError> {
    validate_take_id(take_id)?;
    let directory = match canonical_existing_namespace(project_dir)? {
        Some(directory) => directory,
        None => project_dir.join(".retakeforge").join("transcripts"),
    };
    paths_in_directory(directory, take_id)
}

/// Owner-qualified paths used by every current-take command. The legacy flat numeric files returned
/// by `transcript_paths` are deliberately separate and are never consulted by these APIs.
pub fn owned_transcript_paths(
    project_dir: &Path,
    take_id: &str,
    take_ownership_id: &TakeOwnershipId,
) -> Result<TranscriptPaths, TranscriptStorageError> {
    validate_take_id(take_id)?;
    let directory = match canonical_existing_owned_namespace(project_dir, take_ownership_id)? {
        Some(directory) => directory,
        None => project_dir
            .join(".retakeforge")
            .join("transcripts")
            .join(OWNED_NAMESPACE)
            .join(take_ownership_id.as_str()),
    };
    paths_in_directory(directory, take_id)
}

/// Error from the checked install seam. Storage owns every byte and rename;
/// the caller owns only the final logical-commit decision.
#[derive(Debug)]
pub enum CheckedTranscriptInstallError<E> {
    Storage(TranscriptStorageError),
    Rejected(E),
}

/// Compatibility wrapper for callers that need no final commit predicate.
pub fn install_transcript_artifact(
    project_dir: &Path,
    take_id: &str,
    generation: u64,
    artifact: &TranscriptArtifact,
) -> Result<TranscriptInstallOutcome, TranscriptStorageError> {
    match install_transcript_artifact_checked(project_dir, take_id, generation, artifact, |_| {
        Ok::<(), Infallible>(())
    }) {
        Ok(outcome) => Ok(outcome),
        Err(CheckedTranscriptInstallError::Storage(error)) => Err(error),
        Err(CheckedTranscriptInstallError::Rejected(never)) => match never {},
    }
}

/// Install one validated successful artifact before attempting its advisory
/// status update. The `before_rotate` callback runs exactly once after the temp
/// artifact has been serialized, fsynced, reopened, deserialized, and validated,
/// and immediately before any active artifact is rotated. Returning an error
/// leaves the active and backup artifacts untouched.
///
/// Lock order is storage transaction lock, then the caller's commit authority.
/// Callers must never hold their coordinator lock while entering this function.
pub fn install_transcript_artifact_checked<E>(
    project_dir: &Path,
    take_id: &str,
    generation: u64,
    artifact: &TranscriptArtifact,
    before_rotate: impl FnOnce(&TranscriptArtifact) -> Result<(), E>,
) -> Result<TranscriptInstallOutcome, CheckedTranscriptInstallError<E>> {
    let storage = CheckedTranscriptInstallError::Storage;
    let _lock = storage_lock().map_err(storage)?;
    validate_take_id(take_id).map_err(storage)?;
    validate_record_owner(artifact.take_ownership_id.as_ref(), None).map_err(storage)?;
    if artifact.media_revision.take_id != take_id {
        return Err(CheckedTranscriptInstallError::Storage(
            TranscriptStorageError::TakeIdMismatch {
                expected: take_id.to_string(),
                actual: artifact.media_revision.take_id.clone(),
            },
        ));
    }

    let directory = ensure_transcript_namespace(project_dir).map_err(storage)?;
    let paths = paths_in_directory(directory, take_id).map_err(storage)?;
    reject_symlinked_entry(&paths.active).map_err(storage)?;
    reject_symlinked_entry(&paths.backup).map_err(storage)?;

    match read_status_file(&paths.status, None) {
        Ok(Some(status)) if status.generation > generation => {
            return Err(CheckedTranscriptInstallError::Storage(
                TranscriptStorageError::StaleGeneration {
                    attempted: generation,
                    persisted: status.generation,
                },
            ));
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(
                target: "retakeforge::transcription::storage",
                take_id,
                generation,
                error = %error,
                "Ignoring unreadable advisory transcript status during artifact install"
            );
        }
    }

    let owner = AttemptOwner::new(take_id, generation);
    let (mut temp, verified) =
        write_artifact_temp(&paths.directory, &owner, "artifact", artifact).map_err(storage)?;
    if verified.media_revision.take_id != take_id {
        return Err(CheckedTranscriptInstallError::Storage(
            TranscriptStorageError::TakeIdMismatch {
                expected: take_id.to_string(),
                actual: verified.media_revision.take_id,
            },
        ));
    }
    validate_record_owner(verified.take_ownership_id.as_ref(), None).map_err(storage)?;

    before_rotate(&verified).map_err(CheckedTranscriptInstallError::Rejected)?;
    rotate_valid_active_to_backup(&paths, take_id, None).map_err(storage)?;
    fs::rename(temp.path(), &paths.active)
        .map_err(TranscriptStorageError::from)
        .map_err(storage)?;
    temp.disarm();
    if injected_storage_fault("post-active-rename-directory-sync") {
        return Err(storage(test_fault_error(
            "post-active-rename-directory-sync",
        )));
    }
    sync_directory(&paths.directory)
        .map_err(TranscriptStorageError::from)
        .map_err(storage)?;

    let status_record = TranscriptStatusRecord {
        take_ownership_id: None,
        generation,
        status: TranscriptStatus::Ok,
        phase: None,
        failure: None,
        active_run_id: Some(verified.run_id),
        artifact_schema_version: Some(verified.schema_version),
    };
    let mut outcome = TranscriptInstallOutcome::default();
    let status_result = if injected_storage_fault("advisory-status-write") {
        Err(test_fault_error("advisory-status-write"))
    } else {
        write_status_unlocked(&paths, &owner, &status_record, None)
    };
    if let Err(error) = status_result {
        tracing::warn!(
            target: "retakeforge::transcription::storage",
            take_id,
            generation,
            error = %error,
            "Transcript artifact installed, but advisory status publication failed"
        );
        outcome
            .warnings
            .push(TranscriptInstallWarning::StatusWriteFailed {
                message: error.to_string(),
            });
    }
    Ok(outcome)
}

/// Owner-bound checked install. Both the namespace and serialized records must carry the same
/// immutable take owner. A record moved from another owner namespace is rejected before rotation.
pub fn install_owned_transcript_artifact_checked<E>(
    project_dir: &Path,
    take_id: &str,
    take_ownership_id: &TakeOwnershipId,
    generation: u64,
    artifact: &TranscriptArtifact,
    before_rotate: impl FnOnce(&TranscriptArtifact) -> Result<(), E>,
) -> Result<TranscriptInstallOutcome, CheckedTranscriptInstallError<E>> {
    let storage = CheckedTranscriptInstallError::Storage;
    let _lock = storage_lock().map_err(storage)?;
    validate_take_id(take_id).map_err(storage)?;
    validate_record_owner(artifact.take_ownership_id.as_ref(), Some(take_ownership_id))
        .map_err(storage)?;
    if artifact.media_revision.take_id != take_id {
        return Err(CheckedTranscriptInstallError::Storage(
            TranscriptStorageError::TakeIdMismatch {
                expected: take_id.to_string(),
                actual: artifact.media_revision.take_id.clone(),
            },
        ));
    }

    let directory =
        ensure_owned_transcript_namespace(project_dir, take_ownership_id).map_err(storage)?;
    let paths = paths_in_directory(directory, take_id).map_err(storage)?;
    reject_symlinked_entry(&paths.active).map_err(storage)?;
    reject_symlinked_entry(&paths.backup).map_err(storage)?;

    match read_status_file(&paths.status, Some(take_ownership_id)) {
        Ok(Some(status)) if status.generation > generation => {
            return Err(CheckedTranscriptInstallError::Storage(
                TranscriptStorageError::StaleGeneration {
                    attempted: generation,
                    persisted: status.generation,
                },
            ));
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(
                target: "retakeforge::transcription::storage",
                take_id,
                generation,
                take_ownership_id = take_ownership_id.as_str(),
                error = %error,
                "Ignoring unreadable owner-bound advisory transcript status during artifact install"
            );
        }
    }

    let attempt_owner = AttemptOwner::new(take_id, generation);
    let (mut temp, verified) =
        write_artifact_temp(&paths.directory, &attempt_owner, "artifact", artifact)
            .map_err(storage)?;
    if verified.media_revision.take_id != take_id {
        return Err(CheckedTranscriptInstallError::Storage(
            TranscriptStorageError::TakeIdMismatch {
                expected: take_id.to_string(),
                actual: verified.media_revision.take_id,
            },
        ));
    }
    validate_record_owner(verified.take_ownership_id.as_ref(), Some(take_ownership_id))
        .map_err(storage)?;

    before_rotate(&verified).map_err(CheckedTranscriptInstallError::Rejected)?;
    rotate_valid_active_to_backup(&paths, take_id, Some(take_ownership_id)).map_err(storage)?;
    fs::rename(temp.path(), &paths.active)
        .map_err(TranscriptStorageError::from)
        .map_err(storage)?;
    temp.disarm();
    if injected_storage_fault("post-active-rename-directory-sync") {
        return Err(storage(test_fault_error(
            "post-active-rename-directory-sync",
        )));
    }
    sync_directory(&paths.directory)
        .map_err(TranscriptStorageError::from)
        .map_err(storage)?;

    let status_record = TranscriptStatusRecord {
        take_ownership_id: Some(take_ownership_id.clone()),
        generation,
        status: TranscriptStatus::Ok,
        phase: None,
        failure: None,
        active_run_id: Some(verified.run_id),
        artifact_schema_version: Some(verified.schema_version),
    };
    let mut outcome = TranscriptInstallOutcome::default();
    let status_result = if injected_storage_fault("advisory-status-write") {
        Err(test_fault_error("advisory-status-write"))
    } else {
        write_status_unlocked(
            &paths,
            &attempt_owner,
            &status_record,
            Some(take_ownership_id),
        )
    };
    if let Err(error) = status_result {
        tracing::warn!(
            target: "retakeforge::transcription::storage",
            take_id,
            generation,
            take_ownership_id = take_ownership_id.as_str(),
            error = %error,
            "Transcript artifact installed, but owner-bound advisory status publication failed"
        );
        outcome
            .warnings
            .push(TranscriptInstallWarning::StatusWriteFailed {
                message: error.to_string(),
            });
    }
    Ok(outcome)
}

/// Load is strictly read-only. If active evidence is unavailable, a separately
/// validated backup is returned with a fallback flag and the active path is not
/// rewritten.
pub fn load_transcript_artifact(
    project_dir: &Path,
    take_id: &str,
) -> Result<LoadedTranscriptArtifact, TranscriptStorageError> {
    let paths = transcript_paths(project_dir, take_id)?;
    match read_artifact_file(&paths.active, take_id, None) {
        Ok(artifact) => Ok(LoadedTranscriptArtifact {
            artifact,
            source: TranscriptArtifactSource::Active,
            recovery_reason: None,
        }),
        Err(active_failure) => match read_artifact_file(&paths.backup, take_id, None) {
            Ok(backup) => Ok(LoadedTranscriptArtifact {
                artifact: backup,
                source: TranscriptArtifactSource::BackupFallback,
                recovery_reason: Some(TranscriptFailureSummary {
                    code: "active-transcript-unavailable".into(),
                    message:
                        "The active transcript was unavailable. A validated backup was loaded."
                            .into(),
                }),
            }),
            Err(backup_failure) => Err(TranscriptStorageError::NoValidArtifact {
                active: Box::new(active_failure),
                backup: Box::new(backup_failure),
            }),
        },
    }
}

/// Optional read for command/status callers. Only the exact "both files are
/// absent" condition becomes `None`; corrupt, unsafe, or unsupported evidence
/// remains a visible error.
pub fn load_optional_transcript_artifact(
    project_dir: &Path,
    take_id: &str,
) -> Result<Option<LoadedTranscriptArtifact>, TranscriptStorageError> {
    match load_transcript_artifact(project_dir, take_id) {
        Ok(loaded) => Ok(Some(loaded)),
        Err(TranscriptStorageError::NoValidArtifact { active, backup })
            if matches!(*active, TranscriptArtifactReadFailure::Missing { .. })
                && matches!(*backup, TranscriptArtifactReadFailure::Missing { .. }) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

pub fn load_owned_transcript_artifact(
    project_dir: &Path,
    take_id: &str,
    take_ownership_id: &TakeOwnershipId,
) -> Result<LoadedTranscriptArtifact, TranscriptStorageError> {
    let paths = owned_transcript_paths(project_dir, take_id, take_ownership_id)?;
    match read_artifact_file(&paths.active, take_id, Some(take_ownership_id)) {
        Ok(artifact) => Ok(LoadedTranscriptArtifact {
            artifact,
            source: TranscriptArtifactSource::Active,
            recovery_reason: None,
        }),
        Err(active_failure) => {
            match read_artifact_file(&paths.backup, take_id, Some(take_ownership_id)) {
                Ok(backup) => Ok(LoadedTranscriptArtifact {
                    artifact: backup,
                    source: TranscriptArtifactSource::BackupFallback,
                    recovery_reason: Some(TranscriptFailureSummary {
                        code: "active-transcript-unavailable".into(),
                        message:
                            "The active transcript was unavailable. A validated backup was loaded."
                                .into(),
                    }),
                }),
                Err(backup_failure) => Err(TranscriptStorageError::NoValidArtifact {
                    active: Box::new(active_failure),
                    backup: Box::new(backup_failure),
                }),
            }
        }
    }
}

pub fn load_optional_owned_transcript_artifact(
    project_dir: &Path,
    take_id: &str,
    take_ownership_id: &TakeOwnershipId,
) -> Result<Option<LoadedTranscriptArtifact>, TranscriptStorageError> {
    match load_owned_transcript_artifact(project_dir, take_id, take_ownership_id) {
        Ok(loaded) => Ok(Some(loaded)),
        Err(TranscriptStorageError::NoValidArtifact { active, backup })
            if matches!(*active, TranscriptArtifactReadFailure::Missing { .. })
                && matches!(*backup, TranscriptArtifactReadFailure::Missing { .. }) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

/// Explicitly heal an invalid active path from the validated backup. Not invoked by ordinary
/// reads, which remain mutation-free.
pub fn repair_active_from_backup(
    project_dir: &Path,
    take_id: &str,
) -> Result<TranscriptRepairOutcome, TranscriptStorageError> {
    let _lock = storage_lock()?;
    let paths = transcript_paths(project_dir, take_id)?;
    let active_failure = match read_artifact_file(&paths.active, take_id, None) {
        Ok(_) => return Ok(TranscriptRepairOutcome::AlreadyValid),
        Err(failure) => failure,
    };
    let backup = read_artifact_file(&paths.backup, take_id, None).map_err(|backup_failure| {
        TranscriptStorageError::NoValidArtifact {
            active: Box::new(active_failure),
            backup: Box::new(backup_failure),
        }
    })?;
    let owner = AttemptOwner::new(take_id, 0);
    let (mut temp, _) = write_artifact_temp(&paths.directory, &owner, "repair", &backup)?;
    reject_symlinked_entry(&paths.active)?;
    fs::rename(temp.path(), &paths.active)?;
    temp.disarm();
    sync_directory(&paths.directory)?;
    Ok(TranscriptRepairOutcome::RepairedFromBackup)
}

pub fn write_transcript_status(
    project_dir: &Path,
    take_id: &str,
    record: &TranscriptStatusRecord,
) -> Result<(), TranscriptStorageError> {
    let _lock = storage_lock()?;
    if injected_storage_fault("next-status-write") {
        return Err(test_fault_error("next-status-write"));
    }
    validate_take_id(take_id)?;
    let directory = ensure_transcript_namespace(project_dir)?;
    let paths = paths_in_directory(directory, take_id)?;
    let owner = AttemptOwner::new(take_id, record.generation);
    write_status_unlocked(&paths, &owner, record, None)
}

pub fn read_transcript_status(
    project_dir: &Path,
    take_id: &str,
) -> Result<Option<TranscriptStatusRecord>, TranscriptStorageError> {
    let paths = transcript_paths(project_dir, take_id)?;
    read_status_file(&paths.status, None)
}

pub fn write_owned_transcript_status(
    project_dir: &Path,
    take_id: &str,
    take_ownership_id: &TakeOwnershipId,
    record: &TranscriptStatusRecord,
) -> Result<(), TranscriptStorageError> {
    let _lock = storage_lock()?;
    if injected_storage_fault("next-status-write") {
        return Err(test_fault_error("next-status-write"));
    }
    validate_take_id(take_id)?;
    validate_record_owner(record.take_ownership_id.as_ref(), Some(take_ownership_id))?;
    let directory = ensure_owned_transcript_namespace(project_dir, take_ownership_id)?;
    let paths = paths_in_directory(directory, take_id)?;
    let attempt_owner = AttemptOwner::new(take_id, record.generation);
    write_status_unlocked(&paths, &attempt_owner, record, Some(take_ownership_id))
}

pub fn read_owned_transcript_status(
    project_dir: &Path,
    take_id: &str,
    take_ownership_id: &TakeOwnershipId,
) -> Result<Option<TranscriptStatusRecord>, TranscriptStorageError> {
    let paths = owned_transcript_paths(project_dir, take_id, take_ownership_id)?;
    read_status_file(&paths.status, Some(take_ownership_id))
}

/// Open only owner-qualified transcript namespaces, clean provably abandoned owner-bound temps,
/// and convert non-live owner-bound pending attempts into advisory interrupted failures. Legacy
/// flat numeric files are neither read nor mutated by startup recovery.
pub fn open_transcript_storage(
    project_dir: &Path,
    live_attempts: &[LiveTranscriptAttempt],
) -> Result<TranscriptStorageOpenReport, TranscriptStorageError> {
    let _lock = storage_lock()?;
    let transcripts = ensure_transcript_namespace(project_dir)?;
    let owned_path = transcripts.join(OWNED_NAMESPACE);
    if !verified_directory_exists(&owned_path)? {
        create_private_directory(&owned_path)?;
        sync_directory(&transcripts)?;
    }
    let owned = fs::canonicalize(&owned_path)?;
    ensure_direct_child(&transcripts, &owned)?;
    tighten_private_directory(&owned)?;

    let mut live_owner_tokens = HashSet::with_capacity(live_attempts.len());
    let mut live_generations = HashSet::with_capacity(live_attempts.len());
    for attempt in live_attempts {
        validate_take_id(&attempt.take_id)?;
        validate_live_attempt(attempt)?;
        live_owner_tokens.insert((
            attempt.take_ownership_id.clone(),
            attempt.owner_token.clone(),
        ));
        live_generations.insert((
            attempt.take_ownership_id.clone(),
            attempt.take_id.clone(),
            attempt.generation,
        ));
    }

    let mut report = TranscriptStorageOpenReport::default();
    for owner_entry in fs::read_dir(&owned)? {
        let owner_entry = owner_entry?;
        let Some(owner_name) = owner_entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Ok(take_ownership_id) = TakeOwnershipId::parse(&owner_name) else {
            continue;
        };
        let metadata = fs::symlink_metadata(owner_entry.path())?;
        if metadata.file_type().is_symlink() {
            return Err(TranscriptStorageError::SymlinkedNamespace {
                path: owner_entry.path(),
            });
        }
        if !metadata.is_dir() {
            continue;
        }
        let owner_dir = fs::canonicalize(owner_entry.path())?;
        ensure_direct_child(&owned, &owner_dir)?;
        tighten_private_directory(&owner_dir)?;

        let mut status_take_ids = Vec::new();
        let mut removed_temp = false;
        for entry in fs::read_dir(&owner_dir)? {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if let Some(parsed) = parse_temp_file_name(&name) {
                if !live_owner_tokens
                    .contains(&(take_ownership_id.clone(), parsed.owner_token.to_string()))
                    && !entry.file_type()?.is_dir()
                {
                    fs::remove_file(entry.path())?;
                    report.cleaned_temp_files.push(entry.path());
                    removed_temp = true;
                }
                continue;
            }
            if let Some(take_id) = name.strip_suffix(".status.json") {
                if validate_take_id(take_id).is_ok() {
                    status_take_ids.push(take_id.to_string());
                }
            }
        }

        status_take_ids.sort();
        for take_id in status_take_ids {
            let paths = paths_in_directory(owner_dir.clone(), &take_id)?;
            let observed = match read_status_file(&paths.status, Some(&take_ownership_id)) {
                Ok(Some(status)) => status,
                Ok(None) => continue,
                Err(error) => {
                    let warning = format!("{owner_name}/{take_id}: {error}");
                    tracing::warn!(
                        target: "retakeforge::transcription::storage",
                        take_id,
                        take_ownership_id = owner_name,
                        error = %error,
                        "Ignoring unreadable owner-bound advisory transcript status during startup"
                    );
                    report.status_warnings.push(warning);
                    continue;
                }
            };
            if observed.status != TranscriptStatus::Pending
                || live_generations.contains(&(
                    take_ownership_id.clone(),
                    take_id.clone(),
                    observed.generation,
                ))
            {
                continue;
            }
            match mark_pending_interrupted_if_unchanged(
                &paths,
                &take_id,
                &take_ownership_id,
                &observed,
            ) {
                Ok(true) => report
                    .interrupted_take_ids
                    .push(format!("{owner_name}/{take_id}")),
                Ok(false) => {}
                Err(error) => {
                    let warning = format!("{owner_name}/{take_id}: {error}");
                    tracing::warn!(
                        target: "retakeforge::transcription::storage",
                        take_id,
                        take_ownership_id = owner_name,
                        error = %error,
                        "Could not publish owner-bound advisory interrupted transcript status"
                    );
                    report.status_warnings.push(warning);
                }
            }
        }
        if removed_temp {
            sync_directory(&owner_dir)?;
        }
    }
    Ok(report)
}

fn storage_lock() -> Result<MutexGuard<'static, ()>, TranscriptStorageError> {
    TRANSCRIPT_STORAGE_LOCK
        .lock()
        .map_err(|_| TranscriptStorageError::StorageLockPoisoned)
}

fn owner_value(owner: Option<&TakeOwnershipId>) -> Option<String> {
    owner.map(|owner| owner.as_str().to_string())
}

fn validate_record_owner(
    actual: Option<&TakeOwnershipId>,
    expected: Option<&TakeOwnershipId>,
) -> Result<(), TranscriptStorageError> {
    if actual == expected {
        Ok(())
    } else {
        Err(TranscriptStorageError::OwnershipMismatch {
            expected: owner_value(expected),
            actual: owner_value(actual),
        })
    }
}

fn validate_take_id(take_id: &str) -> Result<(), TranscriptStorageError> {
    let reason = if take_id.is_empty() {
        Some("must not be empty")
    } else if take_id.len() > MAX_TAKE_ID_BYTES {
        Some("exceeds the 128-byte limit")
    } else if !take_id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Some("must contain only ASCII letters, digits, hyphen, or underscore")
    } else {
        None
    };
    if let Some(reason) = reason {
        return Err(TranscriptStorageError::InvalidTakeId {
            value: take_id.to_string(),
            reason,
        });
    }
    Ok(())
}

fn paths_in_directory(
    directory: PathBuf,
    take_id: &str,
) -> Result<TranscriptPaths, TranscriptStorageError> {
    validate_take_id(take_id)?;
    let paths = TranscriptPaths {
        active: directory.join(format!("{take_id}.json")),
        backup: directory.join(format!("{take_id}.json.bak")),
        status: directory.join(format!("{take_id}.status.json")),
        directory,
    };
    for path in [&paths.active, &paths.backup, &paths.status] {
        if path.parent() != Some(paths.directory.as_path()) || !path.starts_with(&paths.directory) {
            return Err(TranscriptStorageError::NamespaceEscape {
                namespace: paths.directory.clone(),
                path: path.clone(),
            });
        }
    }
    Ok(paths)
}

fn canonical_existing_namespace(
    project_dir: &Path,
) -> Result<Option<PathBuf>, TranscriptStorageError> {
    if !verified_directory_exists(project_dir)? {
        return Ok(None);
    }
    let project = fs::canonicalize(project_dir)?;
    let forge = project.join(".retakeforge");
    if !verified_directory_exists(&forge)? {
        return Ok(None);
    }
    let forge = fs::canonicalize(&forge)?;
    ensure_direct_child(&project, &forge)?;

    let transcripts = forge.join("transcripts");
    if !verified_directory_exists(&transcripts)? {
        return Ok(None);
    }
    let transcripts = fs::canonicalize(&transcripts)?;
    ensure_direct_child(&forge, &transcripts)?;
    Ok(Some(transcripts))
}

fn canonical_existing_owned_namespace(
    project_dir: &Path,
    take_ownership_id: &TakeOwnershipId,
) -> Result<Option<PathBuf>, TranscriptStorageError> {
    let Some(transcripts) = canonical_existing_namespace(project_dir)? else {
        return Ok(None);
    };
    let owned_path = transcripts.join(OWNED_NAMESPACE);
    if !verified_directory_exists(&owned_path)? {
        return Ok(None);
    }
    let owned = fs::canonicalize(&owned_path)?;
    ensure_direct_child(&transcripts, &owned)?;

    let owner_path = owned.join(take_ownership_id.as_str());
    if !verified_directory_exists(&owner_path)? {
        return Ok(None);
    }
    let owner = fs::canonicalize(&owner_path)?;
    ensure_direct_child(&owned, &owner)?;
    Ok(Some(owner))
}

fn ensure_transcript_namespace(project_dir: &Path) -> Result<PathBuf, TranscriptStorageError> {
    if !verified_directory_exists(project_dir)? {
        return Err(TranscriptStorageError::Io(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            format!(
                "project directory does not exist: {}",
                project_dir.display()
            ),
        )));
    }
    let project = fs::canonicalize(project_dir)?;

    let forge_path = project.join(".retakeforge");
    if !verified_directory_exists(&forge_path)? {
        create_private_directory(&forge_path)?;
        sync_directory(&project)?;
    }
    let forge = fs::canonicalize(&forge_path)?;
    ensure_direct_child(&project, &forge)?;
    tighten_private_directory(&forge)?;

    let transcripts_path = forge.join("transcripts");
    if !verified_directory_exists(&transcripts_path)? {
        create_private_directory(&transcripts_path)?;
        sync_directory(&forge)?;
    }
    let transcripts = fs::canonicalize(&transcripts_path)?;
    ensure_direct_child(&forge, &transcripts)?;
    tighten_private_directory(&transcripts)?;
    Ok(transcripts)
}

fn ensure_owned_transcript_namespace(
    project_dir: &Path,
    take_ownership_id: &TakeOwnershipId,
) -> Result<PathBuf, TranscriptStorageError> {
    let transcripts = ensure_transcript_namespace(project_dir)?;
    let owned_path = transcripts.join(OWNED_NAMESPACE);
    if !verified_directory_exists(&owned_path)? {
        create_private_directory(&owned_path)?;
        sync_directory(&transcripts)?;
    }
    let owned = fs::canonicalize(&owned_path)?;
    ensure_direct_child(&transcripts, &owned)?;
    tighten_private_directory(&owned)?;

    let owner_path = owned.join(take_ownership_id.as_str());
    if !verified_directory_exists(&owner_path)? {
        create_private_directory(&owner_path)?;
        sync_directory(&owned)?;
    }
    let owner = fs::canonicalize(&owner_path)?;
    ensure_direct_child(&owned, &owner)?;
    tighten_private_directory(&owner)?;
    Ok(owner)
}

fn create_private_directory(path: &Path) -> Result<(), TranscriptStorageError> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)?;
    tighten_private_directory(path)
}

fn tighten_private_directory(path: &Path) -> Result<(), TranscriptStorageError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn tighten_private_file(path: &Path) -> Result<(), TranscriptStorageError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

fn tighten_owned_transcript_files(directory: &Path) -> Result<(), TranscriptStorageError> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !is_owned_transcript_name(&name) {
            continue;
        }
        let metadata = fs::symlink_metadata(entry.path())?;
        if metadata.file_type().is_symlink() {
            return Err(TranscriptStorageError::SymlinkedStorageEntry { path: entry.path() });
        }
        if metadata.is_file() {
            tighten_private_file(&entry.path())?;
        }
    }
    Ok(())
}

fn is_owned_transcript_name(name: &str) -> bool {
    if parse_temp_file_name(name).is_some() {
        return true;
    }
    [".status.json", ".json.bak", ".json"]
        .into_iter()
        .find_map(|suffix| name.strip_suffix(suffix))
        .is_some_and(|take_id| validate_take_id(take_id).is_ok())
}

fn verified_directory_exists(path: &Path) -> Result<bool, TranscriptStorageError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(TranscriptStorageError::SymlinkedNamespace {
                path: path.to_path_buf(),
            })
        }
        Ok(metadata) if !metadata.is_dir() => Err(TranscriptStorageError::NamespaceNotDirectory {
            path: path.to_path_buf(),
        }),
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(TranscriptStorageError::Io(error)),
    }
}

fn ensure_direct_child(parent: &Path, child: &Path) -> Result<(), TranscriptStorageError> {
    if child.parent() != Some(parent) || !child.starts_with(parent) {
        return Err(TranscriptStorageError::NamespaceEscape {
            namespace: parent.to_path_buf(),
            path: child.to_path_buf(),
        });
    }
    Ok(())
}

fn reject_symlinked_entry(path: &Path) -> Result<(), TranscriptStorageError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            Err(TranscriptStorageError::SymlinkedStorageEntry {
                path: path.to_path_buf(),
            })
        }
        Ok(_) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(TranscriptStorageError::Io(error)),
    }
}

fn read_artifact_file(
    path: &Path,
    expected_take_id: &str,
    expected_owner: Option<&TakeOwnershipId>,
) -> Result<TranscriptArtifact, TranscriptArtifactReadFailure> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => {
            return Err(TranscriptArtifactReadFailure::UnsafeSymlink {
                path: path.to_path_buf(),
            });
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(TranscriptArtifactReadFailure::Missing {
                path: path.to_path_buf(),
            });
        }
        Err(source) => {
            return Err(TranscriptArtifactReadFailure::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    }
    let file = File::open(path).map_err(|source| TranscriptArtifactReadFailure::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let artifact: TranscriptArtifact =
        serde_json::from_reader(BufReader::new(file)).map_err(|source| {
            TranscriptArtifactReadFailure::Json {
                path: path.to_path_buf(),
                source,
            }
        })?;
    validate_transcript_artifact(&artifact).map_err(|source| {
        TranscriptArtifactReadFailure::Invalid {
            path: path.to_path_buf(),
            source,
        }
    })?;
    if artifact.media_revision.take_id != expected_take_id {
        return Err(TranscriptArtifactReadFailure::TakeIdMismatch {
            path: path.to_path_buf(),
            expected: expected_take_id.to_string(),
            actual: artifact.media_revision.take_id.clone(),
        });
    }
    if artifact.take_ownership_id.as_ref() != expected_owner {
        return Err(TranscriptArtifactReadFailure::OwnershipMismatch {
            path: path.to_path_buf(),
            expected: owner_value(expected_owner),
            actual: owner_value(artifact.take_ownership_id.as_ref()),
        });
    }
    Ok(artifact)
}

fn read_status_file(
    path: &Path,
    expected_owner: Option<&TakeOwnershipId>,
) -> Result<Option<TranscriptStatusRecord>, TranscriptStorageError> {
    reject_symlinked_entry(path)?;
    let file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(TranscriptStorageError::Io(error)),
    };
    let record: TranscriptStatusRecord = serde_json::from_reader(BufReader::new(file))?;
    validate_transcript_status_record(&record)?;
    validate_record_owner(record.take_ownership_id.as_ref(), expected_owner)?;
    Ok(Some(record))
}

fn write_artifact_temp(
    directory: &Path,
    owner: &AttemptOwner,
    kind: &str,
    artifact: &TranscriptArtifact,
) -> Result<(TempPathGuard, TranscriptArtifact), TranscriptStorageError> {
    let (guard, file) = create_unique_temp(directory, owner, kind)?;
    write_json_and_sync(file, artifact)?;
    let verified: TranscriptArtifact =
        serde_json::from_reader(BufReader::new(File::open(guard.path())?))?;
    validate_transcript_artifact(&verified)?;
    Ok((guard, verified))
}

fn write_status_unlocked(
    paths: &TranscriptPaths,
    owner: &AttemptOwner,
    record: &TranscriptStatusRecord,
    expected_owner: Option<&TakeOwnershipId>,
) -> Result<(), TranscriptStorageError> {
    validate_transcript_status_record(record)?;
    validate_record_owner(record.take_ownership_id.as_ref(), expected_owner)?;
    match read_status_file(&paths.status, expected_owner) {
        Ok(Some(persisted)) if persisted.generation > record.generation => {
            return Err(TranscriptStorageError::StaleGeneration {
                attempted: record.generation,
                persisted: persisted.generation,
            });
        }
        Ok(_) => {}
        Err(TranscriptStorageError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let (mut temp, _) = write_status_temp(&paths.directory, owner, record)?;
    reject_symlinked_entry(&paths.status)?;
    atomic_replace_file(temp.path(), &paths.status)?;
    temp.disarm();
    sync_directory(&paths.directory)?;
    Ok(())
}

fn write_status_temp(
    directory: &Path,
    owner: &AttemptOwner,
    record: &TranscriptStatusRecord,
) -> Result<(TempPathGuard, TranscriptStatusRecord), TranscriptStorageError> {
    let (guard, file) = create_unique_temp(directory, owner, "status")?;
    write_json_and_sync(file, record)?;
    let verified: TranscriptStatusRecord =
        serde_json::from_reader(BufReader::new(File::open(guard.path())?))?;
    validate_transcript_status_record(&verified)?;
    Ok((guard, verified))
}

fn write_json_and_sync<T: serde::Serialize>(
    file: File,
    value: &T,
) -> Result<(), TranscriptStorageError> {
    let mut writer = BufWriter::new(file);
    serde_json::to_writer_pretty(&mut writer, value)?;
    writer.write_all(b"\n")?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(())
}

/// Rotate only a validated active artifact. If active is corrupt while backup is
/// valid, the backup is deliberately preserved and the new active replaces the
/// corrupt path directly. On the Linux-qualified path, rename atomically
/// replaces an existing backup without a pre-delete. Cross-platform replacement
/// semantics remain deferred.
fn rotate_valid_active_to_backup(
    paths: &TranscriptPaths,
    take_id: &str,
    expected_owner: Option<&TakeOwnershipId>,
) -> Result<bool, TranscriptStorageError> {
    if read_artifact_file(&paths.active, take_id, expected_owner).is_err() {
        return Ok(false);
    }
    reject_symlinked_entry(&paths.backup)?;
    fs::rename(&paths.active, &paths.backup)?;
    Ok(true)
}

fn mark_pending_interrupted_if_unchanged(
    paths: &TranscriptPaths,
    take_id: &str,
    take_ownership_id: &TakeOwnershipId,
    observed: &TranscriptStatusRecord,
) -> Result<bool, TranscriptStorageError> {
    let Some(mut current) = read_status_file(&paths.status, Some(take_ownership_id))? else {
        return Ok(false);
    };
    if current.generation != observed.generation || current.status != TranscriptStatus::Pending {
        return Ok(false);
    }
    current.status = TranscriptStatus::Failed;
    current.failure = Some(TranscriptFailureSummary {
        code: "interrupted".into(),
        message: "Transcription was interrupted before it completed.".into(),
    });
    let owner = AttemptOwner::new(take_id, current.generation);
    write_status_unlocked(paths, &owner, &current, Some(take_ownership_id))?;
    Ok(true)
}

fn create_unique_temp(
    directory: &Path,
    owner: &AttemptOwner,
    kind: &str,
) -> Result<(TempPathGuard, File), TranscriptStorageError> {
    debug_assert!(matches!(kind, "artifact" | "status" | "repair"));
    loop {
        let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!(
            "{TEMP_PREFIX}{}.{kind}.{counter}{TEMP_SUFFIX}",
            owner.token
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(file) => {
                tighten_private_file(&path)?;
                return Ok((TempPathGuard::new(path), file));
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(TranscriptStorageError::Io(error)),
        }
    }
}

#[derive(Clone, Debug)]
struct AttemptOwner {
    token: String,
}

impl AttemptOwner {
    fn new(take_id: &str, generation: u64) -> Self {
        let process_id = std::process::id();
        let nonce = ATTEMPT_NONCE.fetch_add(1, Ordering::Relaxed);
        let take_hash = take_id_hash(take_id);
        Self {
            token: format!("v1_{process_id}_{generation}_{nonce}_{take_hash}"),
        }
    }
}

#[derive(Debug)]
struct ParsedOwnerToken<'a> {
    generation: u64,
    take_hash: &'a str,
}

fn parse_owner_token(token: &str) -> Option<ParsedOwnerToken<'_>> {
    let mut parts = token.split('_');
    if parts.next()? != "v1" {
        return None;
    }
    parse_canonical_decimal(parts.next()?)?
        .parse::<u32>()
        .ok()?;
    let generation = parse_canonical_decimal(parts.next()?)?
        .parse::<u64>()
        .ok()?;
    parse_canonical_decimal(parts.next()?)?
        .parse::<u64>()
        .ok()?;
    let take_hash = parts.next()?;
    if parts.next().is_some()
        || take_hash.len() != 64
        || !take_hash.bytes().all(|byte| byte.is_ascii_hexdigit())
    {
        return None;
    }
    Some(ParsedOwnerToken {
        generation,
        take_hash,
    })
}

fn parse_canonical_decimal(value: &str) -> Option<&str> {
    if value.is_empty()
        || (value.len() > 1 && value.starts_with('0'))
        || !value.bytes().all(|byte| byte.is_ascii_digit())
    {
        return None;
    }
    Some(value)
}

fn take_id_hash(take_id: &str) -> String {
    let digest = Sha256::digest(take_id.as_bytes());
    let mut output = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn validate_live_attempt(attempt: &LiveTranscriptAttempt) -> Result<(), TranscriptStorageError> {
    let parsed = parse_owner_token(&attempt.owner_token).ok_or_else(|| {
        TranscriptStorageError::InvalidTempOwnerToken {
            token: attempt.owner_token.clone(),
        }
    })?;
    if parsed.generation != attempt.generation || parsed.take_hash != take_id_hash(&attempt.take_id)
    {
        return Err(TranscriptStorageError::InvalidTempOwnerToken {
            token: attempt.owner_token.clone(),
        });
    }
    Ok(())
}

struct ParsedTempFile<'a> {
    owner_token: &'a str,
}

fn parse_temp_file_name(name: &str) -> Option<ParsedTempFile<'_>> {
    let body = name.strip_prefix(TEMP_PREFIX)?.strip_suffix(TEMP_SUFFIX)?;
    let mut parts = body.split('.');
    let owner_token = parts.next()?;
    let kind = parts.next()?;
    let sequence = parts.next()?;
    if parts.next().is_some()
        || !matches!(kind, "artifact" | "status" | "repair")
        || parse_canonical_decimal(sequence).is_none()
        || parse_owner_token(owner_token).is_none()
    {
        return None;
    }
    Some(ParsedTempFile { owner_token })
}

fn atomic_replace_file(temp: &Path, target: &Path) -> Result<(), std::io::Error> {
    fs::rename(temp, target)
}

#[cfg(unix)]
fn sync_directory(directory: &Path) -> Result<(), std::io::Error> {
    File::open(directory)?.sync_all()
}

// Non-Unix rename replacement and directory-durability semantics require platform adapters and are
// intentionally deferred while this module targets Unix.
#[cfg(not(unix))]
fn sync_directory(_directory: &Path) -> Result<(), std::io::Error> {
    Ok(())
}

struct TempPathGuard {
    path: PathBuf,
    remove_on_drop: bool,
}

impl TempPathGuard {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            remove_on_drop: true,
        }
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn disarm(&mut self) {
        self.remove_on_drop = false;
    }
}

impl Drop for TempPathGuard {
    fn drop(&mut self) {
        if self.remove_on_drop {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeaxis::{DurationMs, Seq, TakeMediaRevision, TakeMs};
    use crate::transcription::artifact::{
        EvidenceRunId, NormalizedAudioRevision, TranscriptEngineProvenance, TranscriptLanguage,
        TranscriptLanguageSource, TranscriptModelProvenance, TranscriptPhase,
        TranscriptPolicyIdentity, TranscriptSegment, TranscriptSegmentId, TranscriptWord,
        TranscriptWordId, TRANSCRIPT_SCHEMA_VERSION,
    };

    fn temp_project(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "rf-transcript-storage-{name}-{}-{}",
            std::process::id(),
            TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn artifact(run_id: &str) -> TranscriptArtifact {
        TranscriptArtifact {
            schema_version: TRANSCRIPT_SCHEMA_VERSION,
            run_id: EvidenceRunId(run_id.into()),
            take_ownership_id: None,
            media_revision: TakeMediaRevision {
                project_id: "project-1".into(),
                take_id: "take-7".into(),
                media_generation: 3,
                first_seq: Seq(40),
                last_seq: Seq(41),
                gop_count: 2,
                duration_ms: DurationMs(2_000),
            },
            timing_table_digest: 55,
            normalized_audio: NormalizedAudioRevision {
                sample_rate_hz: 16_000,
                channels: 1,
                sample_format: "s16le".into(),
                sample_count: 32_000,
                pcm_sha256: "a".repeat(64),
            },
            // Storage fixtures exercise rotation, not timing: unqualified is the honest
            // label for evidence that never went through the extraction seam.
            timing_qualification: TimingQualification::unknown(),
            language: TranscriptLanguage {
                requested: None,
                resolved: "en".into(),
                source: TranscriptLanguageSource::Detected,
            },
            engine: TranscriptEngineProvenance {
                engine_id: "parakeet".into(),
                adapter_version: 1,
                runtime_name: "whisper.cpp".into(),
                runtime_version: "v1.9.2".into(),
                runtime_revision: "306c88f4".into(),
                word_time_unit_ms: 10,
                word_grouping_version: 1,
                chunk_policy: Some(TranscriptPolicyIdentity {
                    id: "parakeet-whole-word-hypothesis-v2".into(),
                    version: 2,
                }),
                confidence_method: "geometric-mean-v1".into(),
                precision_qualification: None,
                precision_edits_authorized: false,
            },
            model: TranscriptModelProvenance {
                model_id: "parakeet-v3".into(),
                artifact_name: "parakeet.bin".into(),
                format: "parakeet-bin".into(),
                quantization: "q8_0".into(),
                byte_length: 100,
                sha256: "b".repeat(64),
                source_revision: "source-revision".into(),
                license: "CC-BY-4.0".into(),
            },
            generated_at: "2026-08-16T00:00:00Z".into(),
            status: TranscriptStatus::Ok,
            text: "hello".into(),
            segments: vec![TranscriptSegment {
                id: TranscriptSegmentId(0),
                start_ms: TakeMs(100),
                end_ms: TakeMs(500),
                word_start: 0,
                word_end: 1,
                text: "hello".into(),
            }],
            words: vec![TranscriptWord {
                id: TranscriptWordId(0),
                segment_id: TranscriptSegmentId(0),
                start_ms: TakeMs(100),
                end_ms: TakeMs(500),
                text: "hello".into(),
                confidence: Some(0.9),
            }],
        }
    }

    fn owned_artifact(run_id: &str, owner: &TakeOwnershipId) -> TranscriptArtifact {
        let mut artifact = artifact(run_id);
        artifact.take_ownership_id = Some(owner.clone());
        artifact
    }

    fn install_owned(
        project: &Path,
        take_id: &str,
        owner: &TakeOwnershipId,
        generation: u64,
        artifact: &TranscriptArtifact,
    ) -> Result<TranscriptInstallOutcome, TranscriptStorageError> {
        match install_owned_transcript_artifact_checked(
            project,
            take_id,
            owner,
            generation,
            artifact,
            |_| Ok::<(), Infallible>(()),
        ) {
            Ok(outcome) => Ok(outcome),
            Err(CheckedTranscriptInstallError::Storage(error)) => Err(error),
            Err(CheckedTranscriptInstallError::Rejected(never)) => match never {},
        }
    }

    fn write_raw_active(project: &Path, value: &serde_json::Value) {
        let directory = ensure_transcript_namespace(project).unwrap();
        let paths = paths_in_directory(directory, "take-7").unwrap();
        fs::write(&paths.active, serde_json::to_vec_pretty(value).unwrap()).unwrap();
    }

    #[test]
    fn storage_reads_legacy_and_approximate_engine_precision_evidence_without_authority() {
        let legacy_project = temp_project("legacy-engine-precision");
        let mut legacy = serde_json::to_value(artifact("run-legacy")).unwrap();
        legacy
            .as_object_mut()
            .unwrap()
            .remove("timingQualification");
        legacy["engine"]
            .as_object_mut()
            .unwrap()
            .remove("chunkPolicy");
        legacy["engine"]["precisionQualification"] =
            serde_json::Value::String("rf-word-start-v1".into());
        legacy["engine"]["precisionEditsAuthorized"] = serde_json::Value::Bool(true);
        write_raw_active(&legacy_project, &legacy);
        let loaded = load_transcript_artifact(&legacy_project, "take-7").unwrap();
        assert_eq!(
            loaded.artifact.timing_qualification,
            TimingQualification::unknown()
        );
        assert!(loaded.artifact.engine.precision_edits_authorized);
        assert!(loaded.artifact.engine.chunk_policy.is_none());
        assert!(!loaded.artifact.effective_precision_edits_authorized());
        let _ = fs::remove_dir_all(legacy_project);

        let approximate_project = temp_project("approximate-engine-precision");
        let mut approximate = artifact("run-approximate");
        approximate.timing_qualification =
            TimingQualification::current_approximate_navigation(16_000).unwrap();
        approximate.engine.precision_qualification = Some("rf-word-start-v1".into());
        approximate.engine.precision_edits_authorized = true;
        write_raw_active(
            &approximate_project,
            &serde_json::to_value(&approximate).unwrap(),
        );
        let loaded = load_transcript_artifact(&approximate_project, "take-7").unwrap();
        assert!(loaded.artifact.timing_qualification.authorizes_navigation());
        assert_eq!(
            loaded.artifact.engine.chunk_policy,
            approximate.engine.chunk_policy
        );
        assert!(loaded.artifact.engine.precision_edits_authorized);
        assert!(!loaded.artifact.effective_precision_edits_authorized());
        let _ = fs::remove_dir_all(approximate_project);
    }

    #[test]
    fn storage_still_rejects_engine_precision_without_engine_qualification() {
        let project = temp_project("malformed-engine-precision");
        let mut malformed = artifact("run-malformed-engine");
        malformed.engine.precision_edits_authorized = true;
        malformed.engine.precision_qualification = None;
        write_raw_active(&project, &serde_json::to_value(malformed).unwrap());
        assert!(matches!(
            load_transcript_artifact(&project, "take-7"),
            Err(TranscriptStorageError::NoValidArtifact { active, .. })
                if matches!(
                    *active,
                    TranscriptArtifactReadFailure::Invalid {
                        source: TranscriptValidationError::PrecisionQualificationRequired,
                        ..
                    }
                )
        ));
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn storage_rejects_forged_unsupported_approximate_qualification() {
        let project = temp_project("forged-timing-qualification");
        let mut forged = serde_json::to_value(artifact("run-forged")).unwrap();
        forged["timingQualification"] = serde_json::json!({
            "kind": "approximate-navigation",
            "basis": {
                "assumedPrimingSourceSamples": 1,
                "assumedPrimingNormalizedSamples": 0,
                "measuredConfigurationSourceRateHz": u32::MAX,
                "measuredConfigurationEncoder": "unsupported-forged-encoder",
                "citedDelayExamples": [{
                    "encoder": "forged-example",
                    "delaySourceSamples": 2,
                    "shiftNormalizedSamples": 0
                }]
            }
        });
        write_raw_active(&project, &forged);
        assert!(matches!(
            load_transcript_artifact(&project, "take-7"),
            Err(TranscriptStorageError::NoValidArtifact { active, .. })
                if matches!(
                    *active,
                    TranscriptArtifactReadFailure::Invalid {
                        source: TranscriptValidationError::InvalidTimingQualification(_),
                        ..
                    }
                )
        ));
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn two_successful_installs_leave_active_and_one_backup() {
        let project = temp_project("rotate");
        assert!(
            install_transcript_artifact(&project, "take-7", 1, &artifact("run-1"))
                .unwrap()
                .warnings
                .is_empty()
        );
        assert!(
            install_transcript_artifact(&project, "take-7", 2, &artifact("run-2"))
                .unwrap()
                .warnings
                .is_empty()
        );

        let paths = transcript_paths(&project, "take-7").unwrap();
        assert_eq!(
            read_artifact_file(&paths.active, "take-7", None)
                .unwrap()
                .run_id,
            EvidenceRunId("run-2".into())
        );
        assert_eq!(
            read_artifact_file(&paths.backup, "take-7", None)
                .unwrap()
                .run_id,
            EvidenceRunId("run-1".into())
        );
        let status = read_transcript_status(&project, "take-7").unwrap().unwrap();
        assert_eq!(status.status, TranscriptStatus::Ok);
        assert_eq!(status.active_run_id, Some(EvidenceRunId("run-2".into())));
        let _ = fs::remove_dir_all(project);
    }

    #[cfg(unix)]
    #[test]
    fn transcript_namespace_and_owned_files_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let project = temp_project("private-modes");
        install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        install_transcript_artifact(&project, "take-7", 2, &artifact("run-2")).unwrap();
        let paths = transcript_paths(&project, "take-7").unwrap();
        for directory in [project.join(".retakeforge"), paths.directory.clone()] {
            assert_eq!(
                fs::metadata(directory).unwrap().permissions().mode() & 0o777,
                0o700
            );
        }
        for file in [&paths.active, &paths.backup, &paths.status] {
            assert_eq!(
                fs::metadata(file).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }

        let mut observed_temp_mode = None;
        install_transcript_artifact_checked(&project, "take-7", 3, &artifact("run-3"), |_| {
            let temp = fs::read_dir(&paths.directory)
                .unwrap()
                .flatten()
                .find(|entry| {
                    entry
                        .file_name()
                        .to_str()
                        .is_some_and(|name| name.starts_with(TEMP_PREFIX))
                })
                .unwrap();
            observed_temp_mode =
                Some(fs::metadata(temp.path()).unwrap().permissions().mode() & 0o777);
            Err::<(), _>(())
        })
        .unwrap_err();
        assert_eq!(observed_temp_mode, Some(0o600));
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn injected_post_rename_sync_failure_leaves_new_valid_active() {
        let project = temp_project("post-rename-sync-fault");
        install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        arm_test_storage_fault(TestStorageFault::PostActiveRenameDirectorySync);
        assert!(matches!(
            install_transcript_artifact(&project, "take-7", 2, &artifact("run-2")),
            Err(TranscriptStorageError::Io(_))
        ));
        assert_eq!(
            load_transcript_artifact(&project, "take-7")
                .unwrap()
                .artifact
                .run_id,
            EvidenceRunId("run-2".into())
        );
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn injected_advisory_status_failure_preserves_successful_install() {
        let project = temp_project("advisory-status-fault");
        arm_test_storage_fault(TestStorageFault::AdvisoryStatusWrite);
        let outcome =
            install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        assert!(matches!(
            outcome.warnings.as_slice(),
            [TranscriptInstallWarning::StatusWriteFailed { .. }]
        ));
        assert_eq!(
            load_transcript_artifact(&project, "take-7")
                .unwrap()
                .artifact
                .run_id,
            EvidenceRunId("run-1".into())
        );
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn injected_initial_status_failure_creates_no_reportable_attempt() {
        let project = temp_project("initial-status-fault");
        let record = TranscriptStatusRecord {
            take_ownership_id: None,
            generation: 5,
            status: TranscriptStatus::Pending,
            phase: Some(TranscriptPhase::Queued),
            failure: None,
            active_run_id: Some(EvidenceRunId("run-5".into())),
            artifact_schema_version: None,
        };
        arm_test_storage_fault(TestStorageFault::NextStatusWrite);
        assert!(write_transcript_status(&project, "take-7", &record).is_err());
        assert_eq!(read_transcript_status(&project, "take-7").unwrap(), None);
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn validator_failure_during_temp_readback_preserves_active() {
        let project = temp_project("failed-install");
        install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        let paths = transcript_paths(&project, "take-7").unwrap();
        let before = fs::read(&paths.active).unwrap();

        let mut invalid = artifact("run-2");
        invalid.normalized_audio.sample_rate_hz = 48_000;
        assert!(matches!(
            install_transcript_artifact(&project, "take-7", 2, &invalid),
            Err(TranscriptStorageError::Validation(
                TranscriptValidationError::InvalidSampleRate { .. }
            ))
        ));
        assert_eq!(fs::read(&paths.active).unwrap(), before);
        assert!(!paths.backup.exists());
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn checked_commit_rejection_occurs_after_verified_temp_and_before_rotation() {
        let project = temp_project("checked-commit-order");
        install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        install_transcript_artifact(&project, "take-7", 2, &artifact("run-2")).unwrap();
        let paths = transcript_paths(&project, "take-7").unwrap();
        let active_before = fs::read(&paths.active).unwrap();
        let backup_before = fs::read(&paths.backup).unwrap();
        let mut hook_called = false;

        let result = install_transcript_artifact_checked(
            &project,
            "take-7",
            3,
            &artifact("run-3"),
            |verified| {
                hook_called = true;
                assert_eq!(verified.run_id, EvidenceRunId("run-3".into()));
                assert_eq!(fs::read(&paths.active).unwrap(), active_before);
                assert_eq!(fs::read(&paths.backup).unwrap(), backup_before);
                let temp_count = fs::read_dir(&paths.directory)
                    .unwrap()
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_str()
                            .is_some_and(|name| name.starts_with(TEMP_PREFIX))
                    })
                    .count();
                assert_eq!(temp_count, 1, "validated temp must still be owned at hook");
                Err::<(), _>("cancel-before-claim")
            },
        );
        assert!(hook_called);
        assert!(matches!(
            result,
            Err(CheckedTranscriptInstallError::Rejected(
                "cancel-before-claim"
            ))
        ));
        assert_eq!(fs::read(&paths.active).unwrap(), active_before);
        assert_eq!(fs::read(&paths.backup).unwrap(), backup_before);
        assert!(fs::read_dir(&paths.directory)
            .unwrap()
            .flatten()
            .all(|entry| !entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.starts_with(TEMP_PREFIX))));
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn load_backup_fallback_is_strictly_read_only() {
        let project = temp_project("read-only-fallback");
        install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        install_transcript_artifact(&project, "take-7", 2, &artifact("run-2")).unwrap();
        let paths = transcript_paths(&project, "take-7").unwrap();
        fs::write(&paths.active, b"{not-json").unwrap();
        let corrupt_active = fs::read(&paths.active).unwrap();
        let backup_before = fs::read(&paths.backup).unwrap();

        let loaded = load_transcript_artifact(&project, "take-7").unwrap();
        assert_eq!(loaded.source, TranscriptArtifactSource::BackupFallback);
        assert_eq!(loaded.artifact.run_id, EvidenceRunId("run-1".into()));
        let recovery = loaded.recovery_reason.as_ref().unwrap();
        assert_eq!(recovery.code, "active-transcript-unavailable");
        let public_json = serde_json::to_string(recovery).unwrap();
        assert!(!public_json.contains(project.to_string_lossy().as_ref()));
        assert!(!public_json.contains("take-7.json"));
        assert_eq!(fs::read(&paths.active).unwrap(), corrupt_active);
        assert_eq!(fs::read(&paths.backup).unwrap(), backup_before);
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn explicit_backup_repair_is_separate_from_load() {
        let project = temp_project("repair");
        install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        install_transcript_artifact(&project, "take-7", 2, &artifact("run-2")).unwrap();
        let paths = transcript_paths(&project, "take-7").unwrap();
        fs::write(&paths.active, b"broken").unwrap();
        assert_eq!(
            repair_active_from_backup(&project, "take-7").unwrap(),
            TranscriptRepairOutcome::RepairedFromBackup
        );
        assert_eq!(
            read_artifact_file(&paths.active, "take-7", None)
                .unwrap()
                .run_id,
            EvidenceRunId("run-1".into())
        );
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn corrupt_active_with_valid_backup_preserves_a_valid_copy_at_rotation_crash_point() {
        let project = temp_project("crash-point");
        install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        install_transcript_artifact(&project, "take-7", 2, &artifact("run-2")).unwrap();
        let paths = transcript_paths(&project, "take-7").unwrap();
        fs::write(&paths.active, b"corrupt-active").unwrap();

        let owner = AttemptOwner::new("take-7", 3);
        let (temp, _) =
            write_artifact_temp(&paths.directory, &owner, "artifact", &artifact("run-3")).unwrap();
        assert!(!rotate_valid_active_to_backup(&paths, "take-7", None).unwrap());
        drop(temp); // Simulate interruption before temp -> active publication.

        assert_eq!(
            read_artifact_file(&paths.backup, "take-7", None)
                .unwrap()
                .run_id,
            EvidenceRunId("run-1".into())
        );
        assert!(matches!(
            load_transcript_artifact(&project, "take-7").unwrap().source,
            TranscriptArtifactSource::BackupFallback
        ));
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn advisory_status_failure_never_rolls_back_installed_artifact() {
        let project = temp_project("status-warning");
        let directory = ensure_transcript_namespace(&project).unwrap();
        let paths = paths_in_directory(directory, "take-7").unwrap();
        fs::create_dir(&paths.status).unwrap();

        let outcome =
            install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        assert!(matches!(
            outcome.warnings.as_slice(),
            [TranscriptInstallWarning::StatusWriteFailed { .. }]
        ));
        assert_eq!(
            load_transcript_artifact(&project, "take-7")
                .unwrap()
                .artifact
                .run_id,
            EvidenceRunId("run-1".into())
        );
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn missing_stale_failed_or_corrupt_status_never_invalidates_artifact() {
        let project = temp_project("advisory-status");
        install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")).unwrap();
        let paths = transcript_paths(&project, "take-7").unwrap();
        let assert_artifact_loads = || {
            assert_eq!(
                load_transcript_artifact(&project, "take-7")
                    .unwrap()
                    .artifact
                    .run_id,
                EvidenceRunId("run-1".into())
            );
        };

        fs::remove_file(&paths.status).unwrap();
        assert_artifact_loads();

        let stale = TranscriptStatusRecord {
            take_ownership_id: None,
            generation: 0,
            status: TranscriptStatus::Ok,
            phase: None,
            failure: None,
            active_run_id: Some(EvidenceRunId("run-stale".into())),
            artifact_schema_version: Some(TRANSCRIPT_SCHEMA_VERSION),
        };
        fs::write(&paths.status, serde_json::to_vec(&stale).unwrap()).unwrap();
        assert_artifact_loads();

        let failed = TranscriptStatusRecord {
            take_ownership_id: None,
            generation: 1,
            status: TranscriptStatus::Failed,
            phase: Some(TranscriptPhase::Transcribing),
            failure: Some(TranscriptFailureSummary {
                code: "engine-failed".into(),
                message: "Engine failed.".into(),
            }),
            active_run_id: None,
            artifact_schema_version: None,
        };
        fs::write(&paths.status, serde_json::to_vec(&failed).unwrap()).unwrap();
        assert_artifact_loads();

        fs::write(&paths.status, b"{broken").unwrap();
        assert_artifact_loads();
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn stale_generations_are_rejected_before_artifact_rotation() {
        let project = temp_project("generation-cas");
        install_transcript_artifact(&project, "take-7", 10, &artifact("run-10")).unwrap();
        let paths = transcript_paths(&project, "take-7").unwrap();
        let active_before = fs::read(&paths.active).unwrap();

        assert!(matches!(
            install_transcript_artifact(&project, "take-7", 9, &artifact("run-9")),
            Err(TranscriptStorageError::StaleGeneration {
                attempted: 9,
                persisted: 10
            })
        ));
        assert_eq!(fs::read(&paths.active).unwrap(), active_before);

        let stale_status = TranscriptStatusRecord {
            take_ownership_id: None,
            generation: 9,
            status: TranscriptStatus::Pending,
            phase: Some(TranscriptPhase::Queued),
            failure: None,
            active_run_id: None,
            artifact_schema_version: None,
        };
        assert!(matches!(
            write_transcript_status(&project, "take-7", &stale_status),
            Err(TranscriptStorageError::StaleGeneration {
                attempted: 9,
                persisted: 10
            })
        ));
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn startup_preserves_live_pending_and_newer_status_generations() {
        let project = temp_project("pending-cas");
        let take_ownership_id = TakeOwnershipId::fixture(1);
        let live = LiveTranscriptAttempt::new("take-live", take_ownership_id.clone(), 9).unwrap();
        write_owned_transcript_status(
            &project,
            "take-live",
            &take_ownership_id,
            &TranscriptStatusRecord {
                take_ownership_id: Some(take_ownership_id.clone()),
                generation: 9,
                status: TranscriptStatus::Pending,
                phase: Some(TranscriptPhase::Transcribing),
                failure: None,
                active_run_id: None,
                artifact_schema_version: None,
            },
        )
        .unwrap();
        let report = open_transcript_storage(&project, std::slice::from_ref(&live)).unwrap();
        assert!(report.interrupted_take_ids.is_empty());
        assert_eq!(
            read_owned_transcript_status(&project, "take-live", &take_ownership_id)
                .unwrap()
                .unwrap()
                .status,
            TranscriptStatus::Pending
        );

        let paths = owned_transcript_paths(&project, "take-live", &take_ownership_id).unwrap();
        let observed = read_owned_transcript_status(&project, "take-live", &take_ownership_id)
            .unwrap()
            .unwrap();
        write_owned_transcript_status(
            &project,
            "take-live",
            &take_ownership_id,
            &TranscriptStatusRecord {
                take_ownership_id: Some(take_ownership_id.clone()),
                generation: 10,
                status: TranscriptStatus::Ok,
                phase: None,
                failure: None,
                active_run_id: Some(EvidenceRunId("run-10".into())),
                artifact_schema_version: Some(TRANSCRIPT_SCHEMA_VERSION),
            },
        )
        .unwrap();
        assert!(!mark_pending_interrupted_if_unchanged(
            &paths,
            "take-live",
            &take_ownership_id,
            &observed,
        )
        .unwrap());
        assert_eq!(
            read_owned_transcript_status(&project, "take-live", &take_ownership_id)
                .unwrap()
                .unwrap()
                .generation,
            10
        );
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn startup_marks_only_non_live_pending_interrupted() {
        let project = temp_project("interrupted");
        let take_ownership_id = TakeOwnershipId::fixture(2);
        write_owned_transcript_status(
            &project,
            "take-7",
            &take_ownership_id,
            &TranscriptStatusRecord {
                take_ownership_id: Some(take_ownership_id.clone()),
                generation: 9,
                status: TranscriptStatus::Pending,
                phase: Some(TranscriptPhase::Transcribing),
                failure: None,
                active_run_id: None,
                artifact_schema_version: None,
            },
        )
        .unwrap();
        let report = open_transcript_storage(&project, &[]).unwrap();
        assert_eq!(
            report.interrupted_take_ids,
            vec![format!("{}/take-7", take_ownership_id.as_str())]
        );
        let status = read_owned_transcript_status(&project, "take-7", &take_ownership_id)
            .unwrap()
            .unwrap();
        assert_eq!(status.status, TranscriptStatus::Failed);
        assert_eq!(status.failure.unwrap().code, "interrupted");
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn cleanup_only_deletes_parseable_non_live_owned_temps() {
        let project = temp_project("cleanup");
        let take_ownership_id = TakeOwnershipId::fixture(3);
        let directory = ensure_owned_transcript_namespace(&project, &take_ownership_id).unwrap();
        let live = LiveTranscriptAttempt::new("take-live", take_ownership_id.clone(), 10).unwrap();
        let live_owner = AttemptOwner {
            token: live.owner_token.clone(),
        };
        let stale_owner = AttemptOwner::new("take-stale", 11);
        assert_ne!(
            LiveTranscriptAttempt::new("take-live", take_ownership_id.clone(), 10)
                .unwrap()
                .owner_token,
            live.owner_token
        );

        let (mut live_guard, live_file) =
            create_unique_temp(&directory, &live_owner, "artifact").unwrap();
        drop(live_file);
        live_guard.disarm();
        let live_temp = live_guard.path().to_path_buf();
        let (mut stale_guard, stale_file) =
            create_unique_temp(&directory, &stale_owner, "status").unwrap();
        drop(stale_file);
        stale_guard.disarm();
        let stale_temp = stale_guard.path().to_path_buf();
        let foreign = directory.join("unrelated.tmp");
        let malformed = directory.join(".transcript-tmp.not-ours.tmp");
        fs::write(&foreign, b"foreign").unwrap();
        fs::write(&malformed, b"malformed").unwrap();

        let report = open_transcript_storage(&project, &[live]).unwrap();
        assert!(live_temp.exists());
        assert!(!stale_temp.exists());
        assert!(foreign.exists());
        assert!(malformed.exists());
        assert_eq!(report.cleaned_temp_files, vec![stale_temp]);
        let _ = fs::remove_dir_all(project);
    }

    #[cfg(unix)]
    #[test]
    fn legacy_numeric_files_remain_byte_and_mode_unchanged_but_are_not_attached() {
        use std::os::unix::fs::PermissionsExt;

        let project = temp_project("legacy-preserve-dont-attach");
        install_transcript_artifact(&project, "take-7", 4, &artifact("legacy-run")).unwrap();
        let legacy_paths = transcript_paths(&project, "take-7").unwrap();
        fs::set_permissions(&legacy_paths.active, fs::Permissions::from_mode(0o640)).unwrap();
        fs::set_permissions(&legacy_paths.status, fs::Permissions::from_mode(0o640)).unwrap();
        let artifact_before = fs::read(&legacy_paths.active).unwrap();
        let status_before = fs::read(&legacy_paths.status).unwrap();

        let current_owner = TakeOwnershipId::fixture(0x700);
        assert!(
            load_optional_owned_transcript_artifact(&project, "take-7", &current_owner,)
                .unwrap()
                .is_none()
        );
        let report = open_transcript_storage(&project, &[]).unwrap();
        assert!(report.interrupted_take_ids.is_empty());
        assert_eq!(fs::read(&legacy_paths.active).unwrap(), artifact_before);
        assert_eq!(fs::read(&legacy_paths.status).unwrap(), status_before);
        assert_eq!(
            fs::metadata(&legacy_paths.active)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
        assert_eq!(
            fs::metadata(&legacy_paths.status)
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn owner_namespace_and_record_must_match() {
        let project = temp_project("owner-mismatch");
        let owner_a = TakeOwnershipId::fixture(0x701);
        let owner_b = TakeOwnershipId::fixture(0x702);
        install_owned(
            &project,
            "take-7",
            &owner_a,
            1,
            &owned_artifact("run-a", &owner_a),
        )
        .unwrap();
        let source = owned_transcript_paths(&project, "take-7", &owner_a).unwrap();
        let destination_dir = ensure_owned_transcript_namespace(&project, &owner_b).unwrap();
        let destination = paths_in_directory(destination_dir, "take-7").unwrap();
        fs::copy(&source.active, &destination.active).unwrap();

        assert!(matches!(
            load_owned_transcript_artifact(&project, "take-7", &owner_b),
            Err(TranscriptStorageError::NoValidArtifact { active, .. })
                if matches!(*active, TranscriptArtifactReadFailure::OwnershipMismatch { .. })
        ));
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn owner_bound_failed_retry_keeps_last_success_readable() {
        let project = temp_project("owned-failed-retry");
        let owner = TakeOwnershipId::fixture(0x703);
        install_owned(
            &project,
            "take-7",
            &owner,
            1,
            &owned_artifact("run-success", &owner),
        )
        .unwrap();
        write_owned_transcript_status(
            &project,
            "take-7",
            &owner,
            &TranscriptStatusRecord {
                take_ownership_id: Some(owner.clone()),
                generation: 2,
                status: TranscriptStatus::Failed,
                phase: None,
                failure: Some(TranscriptFailureSummary {
                    code: "engine-failed".into(),
                    message: "Engine failed.".into(),
                }),
                active_run_id: Some(EvidenceRunId("run-retry".into())),
                artifact_schema_version: Some(TRANSCRIPT_SCHEMA_VERSION),
            },
        )
        .unwrap();

        assert_eq!(
            load_owned_transcript_artifact(&project, "take-7", &owner)
                .unwrap()
                .artifact
                .run_id,
            EvidenceRunId("run-success".into())
        );
        assert_eq!(
            read_owned_transcript_status(&project, "take-7", &owner)
                .unwrap()
                .unwrap()
                .status,
            TranscriptStatus::Failed
        );
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn namespace_is_created_one_level_at_a_time_and_paths_are_contained() {
        let project = temp_project("namespace");
        let directory = ensure_transcript_namespace(&project).unwrap();
        assert!(directory.is_dir());
        let paths = transcript_paths(&project, "take-7").unwrap();
        assert_eq!(paths.directory, directory);
        for path in [paths.active, paths.backup, paths.status] {
            assert_eq!(path.parent(), Some(directory.as_path()));
            assert!(path.starts_with(&directory));
        }
        let _ = fs::remove_dir_all(project);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_transcript_namespace_is_rejected_without_outside_writes() {
        use std::os::unix::fs::symlink;

        let project = temp_project("namespace-symlink");
        let outside = temp_project("namespace-outside");
        let forge = project.join(".retakeforge");
        fs::create_dir(&forge).unwrap();
        symlink(&outside, forge.join("transcripts")).unwrap();

        assert!(matches!(
            install_transcript_artifact(&project, "take-7", 1, &artifact("run-1")),
            Err(TranscriptStorageError::SymlinkedNamespace { .. })
        ));
        assert!(fs::read_dir(&outside).unwrap().next().is_none());
        let _ = fs::remove_dir_all(project);
        let _ = fs::remove_dir_all(outside);
    }

    #[test]
    fn take_id_allowlist_rejects_controls_unicode_dots_and_unbounded_names() {
        let project = temp_project("take-id");
        for take_id in [
            "", "..", "take..7", "../take", "take/7", "take\\7", "take\n7", "take\t7", "take.7",
            "táke-7",
        ] {
            assert!(matches!(
                transcript_paths(&project, take_id),
                Err(TranscriptStorageError::InvalidTakeId { .. })
            ));
        }
        assert!(matches!(
            transcript_paths(&project, &"a".repeat(MAX_TAKE_ID_BYTES + 1)),
            Err(TranscriptStorageError::InvalidTakeId { .. })
        ));
        for take_id in ["7", "take-7", "take_7", "TAKE-7"] {
            assert!(transcript_paths(&project, take_id).is_ok());
        }
        let _ = fs::remove_dir_all(project);
    }

    #[test]
    fn status_record_uses_atomic_decimal_string_roundtrip() {
        let project = temp_project("status");
        let record = TranscriptStatusRecord {
            take_ownership_id: None,
            generation: u64::MAX,
            status: TranscriptStatus::Failed,
            phase: None,
            failure: Some(TranscriptFailureSummary {
                code: "model-required".into(),
                message: "Install a verified model.".into(),
            }),
            active_run_id: Some(EvidenceRunId("run-1".into())),
            artifact_schema_version: Some(TRANSCRIPT_SCHEMA_VERSION),
        };
        write_transcript_status(&project, "take-7", &record).unwrap();
        assert_eq!(
            read_transcript_status(&project, "take-7").unwrap(),
            Some(record)
        );
        let paths = transcript_paths(&project, "take-7").unwrap();
        let value: serde_json::Value =
            serde_json::from_slice(&fs::read(paths.status).unwrap()).unwrap();
        assert_eq!(value["generation"], u64::MAX.to_string());
        let _ = fs::remove_dir_all(project);
    }
}
