//! Manual-transcription admission, lifecycle fencing, and commit linearization.
//!
//! The coordinator owns no `AppHandle` and no worker handle. A worker owns the
//! temporary `AppHandle` it needs, refers back here through `Weak`, and always
//! reports completion. This avoids an AppHandle -> AppState -> coordinator ->
//! worker cycle while still letting shutdown cancel and await every admitted job.

use super::artifact::{
    EvidenceRunId, TranscriptFailureSummary, TranscriptPhase, TranscriptStatus,
    TranscriptUpdatedPayload,
};
use super::extraction::CancelToken;
use crate::buffer::SourceId;
use crate::timeaxis::TakeMediaRevision;
use crate::types::{ProjectId, TakeId, TakeOwnershipId, TakeRef};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use thiserror::Error;

const TERMINAL_HISTORY_LIMIT: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct JobIdentity {
    pub project_id: ProjectId,
    pub take_id: TakeId,
    pub take_ownership_id: TakeOwnershipId,
    pub generation: u64,
    pub run_id: EvidenceRunId,
}

#[derive(Clone, Debug)]
pub struct FrozenTake {
    pub take_ref: TakeRef,
    pub take_ownership_id: TakeOwnershipId,
    pub project_dir: PathBuf,
    pub media_revision: TakeMediaRevision,
    pub media_source_id: String,
}

#[derive(Clone, Debug)]
pub struct TranscriptionJob {
    pub identity: JobIdentity,
    pub frozen: FrozenTake,
    pub cancel: CancelToken,
    pub stale_artifact_schema_version: Option<u32>,
}

impl TranscriptionJob {
    pub fn initial_payload(&self) -> TranscriptUpdatedPayload {
        TranscriptUpdatedPayload {
            project_id: self.identity.project_id,
            take_id: self.identity.take_id,
            generation: self.identity.generation,
            status: TranscriptStatus::Pending,
            phase: Some(TranscriptPhase::Queued),
            progress: None,
            active_run_id: Some(self.identity.run_id.clone()),
            artifact_schema_version: self.stale_artifact_schema_version,
            stale_artifact_available: self.stale_artifact_schema_version.is_some(),
            error: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CancelCause {
    User,
    Preempted,
    Lifecycle,
    Shutdown,
}

impl CancelCause {
    pub fn failure(&self) -> TranscriptFailureSummary {
        match self {
            Self::User => TranscriptFailureSummary {
                code: "cancelled".into(),
                message: "Transcription was cancelled.".into(),
            },
            Self::Preempted => TranscriptFailureSummary {
                code: "preempted".into(),
                message: "Capture or Delay Loop started. Retry transcription manually.".into(),
            },
            Self::Lifecycle => TranscriptFailureSummary {
                code: "project-changed".into(),
                message: "The project or take changed before transcription completed.".into(),
            },
            Self::Shutdown => TranscriptFailureSummary {
                code: "interrupted".into(),
                message: "Transcription was interrupted before it completed.".into(),
            },
        }
    }
}

#[derive(Clone, Debug)]
pub enum JobAction {
    Run(TranscriptionJob),
    Terminal(TranscriptionJob, TranscriptFailureSummary),
}

#[derive(Clone, Debug)]
pub struct Admission {
    pub job: TranscriptionJob,
    pub payload: TranscriptUpdatedPayload,
}

#[derive(Clone, Debug)]
pub struct AdmissionPublication {
    pub payload: TranscriptUpdatedPayload,
    pub action: Option<JobAction>,
}

#[derive(Clone, Debug)]
pub struct CancelOutcome {
    pub payload: TranscriptUpdatedPayload,
    pub action: Option<JobAction>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LifecycleScope {
    All,
    Project(ProjectId),
    Take {
        project_id: ProjectId,
        take_id: TakeId,
    },
}

impl LifecycleScope {
    fn affects(&self, job: &TranscriptionJob) -> bool {
        match self {
            Self::All => true,
            Self::Project(project_id) => job.identity.project_id == *project_id,
            Self::Take {
                project_id,
                take_id,
            } => job.identity.project_id == *project_id && job.identity.take_id == *take_id,
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CoordinatorError {
    #[error("one active and one pending transcription request are already reserved")]
    Capacity,
    #[error("this take already has an active or pending transcription request")]
    DuplicateTarget,
    #[error("a project lifecycle operation blocks this transcription request")]
    LifecycleBlocked,
    #[error("the application is shutting down")]
    ShuttingDown,
    #[error("transcript attempt generation overflowed")]
    GenerationOverflow,
    #[error("OS entropy was unavailable for transcript run identity")]
    RunIdUnavailable,
    #[error("the requested transcript attempt is no longer current")]
    StaleAttempt,
    #[error("no matching transcript attempt is active or pending")]
    NoMatchingAttempt,
    #[error("the transcript artifact has already reached its logical commit point")]
    CommitClaimed,
    #[error("the coordinator lock is poisoned")]
    LockPoisoned,
    #[error("the lifecycle fence counter overflowed")]
    FenceOverflow,
    #[error("another model verification or import operation is active")]
    ModelOperationBusy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EntryState {
    Admitting,
    PublishingInitial,
    Ready,
    Running,
    Committing,
    Terminalizing,
}

#[derive(Clone, Debug)]
struct Entry {
    job: TranscriptionJob,
    payload: TranscriptUpdatedPayload,
    state: EntryState,
    cancel_cause: Option<CancelCause>,
}

#[derive(Clone, Debug)]
struct TerminalRecord {
    take_ownership_id: TakeOwnershipId,
    payload: TranscriptUpdatedPayload,
}

#[derive(Default)]
struct Inner {
    active: Option<Entry>,
    pending: Option<Entry>,
    generation_floor: HashMap<TakeOwnershipId, u64>,
    terminal_history: VecDeque<TerminalRecord>,
    fences: HashMap<u64, LifecycleScope>,
    next_fence_id: u64,
    shutting_down: bool,
    model_operation: Option<CancelToken>,
}

pub struct TranscriptionCoordinator {
    inner: Mutex<Inner>,
    changed: Condvar,
    sidecar_path: PathBuf,
}

impl TranscriptionCoordinator {
    pub fn new(sidecar_path: PathBuf) -> Self {
        Self {
            inner: Mutex::new(Inner::default()),
            changed: Condvar::new(),
            sidecar_path,
        }
    }

    pub fn sidecar_path(&self) -> &Path {
        &self.sidecar_path
    }

    pub fn reserve(
        &self,
        frozen: FrozenTake,
        persisted_generation: u64,
        stale_artifact_schema_version: Option<u32>,
    ) -> Result<Admission, CoordinatorError> {
        let mut inner = self.lock()?;
        if inner.shutting_down {
            return Err(CoordinatorError::ShuttingDown);
        }
        if inner
            .fences
            .values()
            .any(|scope| scope.affects_frozen(&frozen))
        {
            return Err(CoordinatorError::LifecycleBlocked);
        }
        if entries(&inner)
            .any(|entry| entry.job.identity.take_ownership_id == frozen.take_ownership_id)
        {
            return Err(CoordinatorError::DuplicateTarget);
        }
        if inner.active.is_some() && inner.pending.is_some() {
            return Err(CoordinatorError::Capacity);
        }

        let key = frozen.take_ownership_id.clone();
        let floor = inner
            .generation_floor
            .get(&key)
            .copied()
            .unwrap_or(0)
            .max(persisted_generation);
        let generation = floor
            .checked_add(1)
            .ok_or(CoordinatorError::GenerationOverflow)?;
        let run_id = EvidenceRunId(format!(
            "transcript-{}",
            SourceId::mint()
                .map_err(|_| CoordinatorError::RunIdUnavailable)?
                .to_hex()
        ));
        inner.generation_floor.insert(key, generation);
        let job = TranscriptionJob {
            identity: JobIdentity {
                project_id: frozen.take_ref.project,
                take_id: frozen.take_ref.take,
                take_ownership_id: frozen.take_ownership_id.clone(),
                generation,
                run_id,
            },
            frozen,
            cancel: CancelToken::new(),
            stale_artifact_schema_version,
        };
        let payload = job.initial_payload();
        let entry = Entry {
            job: job.clone(),
            payload: payload.clone(),
            state: EntryState::Admitting,
            cancel_cause: None,
        };
        if inner.active.is_none() {
            inner.active = Some(entry);
        } else {
            inner.pending = Some(entry);
        }
        Ok(Admission { job, payload })
    }

    /// Revalidate the small current-project/hold facts after reservation and
    /// before the first durable queued-status write. A lifecycle operation that
    /// starts later still marks the admitting entry and waits for its finalizer.
    pub fn validate_admission(
        &self,
        identity: &JobIdentity,
        validate_current: impl FnOnce() -> Result<(), TranscriptFailureSummary>,
    ) -> Result<(), ClaimCommitError> {
        let mut inner = self.lock().map_err(ClaimCommitError::Coordinator)?;
        let location = locate(&inner, identity).ok_or(ClaimCommitError::NotCurrent)?;
        let blocked = inner
            .fences
            .values()
            .any(|scope| scope.affects(&entry_ref(&inner, location).job));
        let shutting_down = inner.shutting_down;
        let entry = entry_mut(&mut inner, location);
        if entry.state != EntryState::Admitting {
            return Err(ClaimCommitError::NotCurrent);
        }
        if shutting_down
            || blocked
            || entry.job.cancel.is_cancelled()
            || entry.cancel_cause.is_some()
        {
            return Err(ClaimCommitError::Cancelled(
                entry.cancel_cause.clone().unwrap_or(CancelCause::Lifecycle),
            ));
        }
        validate_current().map_err(ClaimCommitError::Validation)
    }

    /// Finish the durable queued-status write. Generation floors are never
    /// rolled back, even when the write failed or a hold raced admission.
    pub fn finish_admission(
        &self,
        identity: &JobIdentity,
        status_durable: bool,
    ) -> Result<Option<JobAction>, CoordinatorError> {
        let mut inner = self.lock()?;
        let location = locate(&inner, identity).ok_or(CoordinatorError::StaleAttempt)?;
        if !status_durable {
            let action = remove_at(&mut inner, location);
            self.changed.notify_all();
            return Ok(action.or_else(|| promote_pending(&mut inner)));
        }

        let entry = entry_mut(&mut inner, location);
        if entry.state != EntryState::Admitting {
            return Err(CoordinatorError::StaleAttempt);
        }
        // No worker or terminal publisher exists until the caller completes the
        // initial event/response handoff. Capture/lifecycle cancellation can mark
        // this entry, but cannot overtake that publication outside the mutex.
        entry.state = EntryState::PublishingInitial;
        Ok(None)
    }

    pub fn begin_initial_publication(
        &self,
        identity: &JobIdentity,
    ) -> Result<Option<TranscriptUpdatedPayload>, CoordinatorError> {
        let inner = self.lock()?;
        let location = locate(&inner, identity).ok_or(CoordinatorError::StaleAttempt)?;
        let entry = entry_ref(&inner, location);
        if entry.state != EntryState::PublishingInitial || entry.cancel_cause.is_some() {
            return Ok(None);
        }
        Ok(Some(entry.payload.clone()))
    }

    pub fn finish_initial_publication(
        &self,
        identity: &JobIdentity,
    ) -> Result<AdmissionPublication, CoordinatorError> {
        let mut inner = self.lock()?;
        let location = locate(&inner, identity).ok_or(CoordinatorError::StaleAttempt)?;
        let entry = entry_mut(&mut inner, location);
        if entry.state != EntryState::PublishingInitial {
            return Err(CoordinatorError::StaleAttempt);
        }
        let action = if let Some(cause) = entry.cancel_cause.clone() {
            entry.state = EntryState::Terminalizing;
            entry.payload.status = TranscriptStatus::Failed;
            entry.payload.phase = None;
            entry.payload.progress = None;
            entry.payload.error = Some(cause.failure());
            Some(JobAction::Terminal(entry.job.clone(), cause.failure()))
        } else if location == Location::Active {
            entry.state = EntryState::Running;
            Some(JobAction::Run(entry.job.clone()))
        } else {
            entry.state = EntryState::Ready;
            None
        };
        Ok(AdmissionPublication {
            payload: entry.payload.clone(),
            action,
        })
    }

    pub fn update_phase(
        &self,
        identity: &JobIdentity,
        phase: TranscriptPhase,
        progress: Option<f32>,
    ) -> Result<Option<TranscriptUpdatedPayload>, CoordinatorError> {
        if progress.is_some_and(|value| !value.is_finite() || !(0.0..=1.0).contains(&value)) {
            return Ok(None);
        }
        let mut inner = self.lock()?;
        let Some(location) = locate(&inner, identity) else {
            return Ok(None);
        };
        let entry = entry_mut(&mut inner, location);
        if entry.cancel_cause.is_some() || entry.state != EntryState::Running {
            return Ok(None);
        }
        entry.payload.status = TranscriptStatus::Pending;
        entry.payload.phase = Some(phase);
        entry.payload.progress = progress;
        entry.payload.error = None;
        Ok(Some(entry.payload.clone()))
    }

    pub fn update_progress(
        &self,
        identity: &JobIdentity,
        progress: f32,
    ) -> Result<Option<TranscriptUpdatedPayload>, CoordinatorError> {
        self.update_phase(identity, TranscriptPhase::Transcribing, Some(progress))
    }

    /// Claim the logical commit point while holding only the small coordinator
    /// mutex. The callback may inspect current project/hold identity, but must not
    /// perform filesystem, hashing, FFmpeg, native, or large-allocation work.
    pub fn claim_commit(
        &self,
        identity: &JobIdentity,
        validate_current: impl FnOnce() -> Result<(), TranscriptFailureSummary>,
    ) -> Result<(), ClaimCommitError> {
        let mut inner = self.lock().map_err(ClaimCommitError::Coordinator)?;
        let location = locate(&inner, identity).ok_or(ClaimCommitError::NotCurrent)?;
        if location != Location::Active {
            return Err(ClaimCommitError::NotCurrent);
        }
        let blocked = inner
            .fences
            .values()
            .any(|scope| scope.affects(&entry_ref(&inner, location).job));
        let shutting_down = inner.shutting_down;
        let entry = entry_mut(&mut inner, location);
        if entry.state == EntryState::Committing {
            return Ok(());
        }
        if entry.state != EntryState::Running {
            return Err(ClaimCommitError::NotCurrent);
        }
        if shutting_down || blocked {
            return Err(ClaimCommitError::Cancelled(
                entry.cancel_cause.clone().unwrap_or(CancelCause::Lifecycle),
            ));
        }
        if entry.job.cancel.is_cancelled() || entry.cancel_cause.is_some() {
            return Err(ClaimCommitError::Cancelled(
                entry.cancel_cause.clone().unwrap_or(CancelCause::Preempted),
            ));
        }
        validate_current().map_err(ClaimCommitError::Validation)?;
        entry.state = EntryState::Committing;
        Ok(())
    }

    pub fn request_cancel(
        &self,
        project_id: ProjectId,
        take_id: TakeId,
        take_ownership_id: &TakeOwnershipId,
        generation: u64,
        run_id: &EvidenceRunId,
    ) -> Result<CancelOutcome, CoordinatorError> {
        let mut inner = self.lock()?;
        let identity = JobIdentity {
            project_id,
            take_id,
            take_ownership_id: take_ownership_id.clone(),
            generation,
            run_id: run_id.clone(),
        };
        let Some(location) = locate(&inner, &identity) else {
            if entries(&inner)
                .any(|entry| entry.job.identity.take_ownership_id == *take_ownership_id)
            {
                return Err(CoordinatorError::StaleAttempt);
            }
            return Err(CoordinatorError::NoMatchingAttempt);
        };
        let entry = entry_mut(&mut inner, location);
        if entry.state == EntryState::Committing {
            return Err(CoordinatorError::CommitClaimed);
        }
        entry.cancel_cause.get_or_insert(CancelCause::User);
        entry.job.cancel.cancel();
        let action = if matches!(entry.state, EntryState::Ready) {
            entry.state = EntryState::Terminalizing;
            Some(JobAction::Terminal(
                entry.job.clone(),
                CancelCause::User.failure(),
            ))
        } else {
            None
        };
        Ok(CancelOutcome {
            payload: entry.payload.clone(),
            action,
        })
    }

    /// Tiny non-waiting capture/Delay transition. The registered heavy worker is
    /// cancelled by `CaptureHoldRegistry`; this additionally clears the bounded
    /// coordinator pending slot and closes the pre-registration race.
    pub fn preempt_for_hold(&self) -> Result<Vec<JobAction>, CoordinatorError> {
        let mut inner = self.lock()?;
        let mut actions = Vec::new();
        for location in [Location::Active, Location::Pending] {
            let Some(entry) = entry_mut_opt(&mut inner, location) else {
                continue;
            };
            if entry.state == EntryState::Committing {
                continue;
            }
            entry.cancel_cause = Some(CancelCause::Preempted);
            entry.job.cancel.cancel();
            if entry.state == EntryState::Ready {
                entry.state = EntryState::Terminalizing;
                actions.push(JobAction::Terminal(
                    entry.job.clone(),
                    CancelCause::Preempted.failure(),
                ));
            }
        }
        Ok(actions)
    }

    pub fn cancellation_failure(
        &self,
        identity: &JobIdentity,
    ) -> Result<Option<TranscriptFailureSummary>, CoordinatorError> {
        let inner = self.lock()?;
        Ok(locate(&inner, identity)
            .and_then(|location| entry_ref(&inner, location).cancel_cause.as_ref())
            .map(CancelCause::failure))
    }

    pub fn set_failure(
        &self,
        identity: &JobIdentity,
        failure: TranscriptFailureSummary,
    ) -> Result<Option<TranscriptUpdatedPayload>, CoordinatorError> {
        let mut inner = self.lock()?;
        let Some(location) = locate(&inner, identity) else {
            return Ok(None);
        };
        let entry = entry_mut(&mut inner, location);
        entry.state = EntryState::Terminalizing;
        entry.payload.status = TranscriptStatus::Failed;
        entry.payload.phase = None;
        entry.payload.progress = None;
        entry.payload.error = Some(failure);
        Ok(Some(entry.payload.clone()))
    }

    pub fn set_success(
        &self,
        identity: &JobIdentity,
        schema_version: u32,
    ) -> Result<Option<TranscriptUpdatedPayload>, CoordinatorError> {
        let mut inner = self.lock()?;
        let Some(location) = locate(&inner, identity) else {
            return Ok(None);
        };
        let entry = entry_mut(&mut inner, location);
        if entry.state != EntryState::Committing {
            return Ok(None);
        }
        entry.payload.status = TranscriptStatus::Ok;
        entry.payload.phase = None;
        entry.payload.progress = None;
        entry.payload.active_run_id = Some(identity.run_id.clone());
        entry.payload.artifact_schema_version = Some(schema_version);
        entry.payload.stale_artifact_available = false;
        entry.payload.error = None;
        Ok(Some(entry.payload.clone()))
    }

    pub fn complete(&self, identity: &JobIdentity) -> Result<Option<JobAction>, CoordinatorError> {
        let mut inner = self.lock()?;
        let location = locate(&inner, identity).ok_or(CoordinatorError::StaleAttempt)?;
        let was_active = location == Location::Active;
        let entry = entry_ref(&inner, location);
        let terminal = entry.payload.clone();
        let take_ownership_id = entry.job.identity.take_ownership_id.clone();
        if matches!(
            terminal.status,
            TranscriptStatus::Ok | TranscriptStatus::Failed
        ) {
            remember_terminal(&mut inner, take_ownership_id, terminal);
        }
        remove_at(&mut inner, location);
        let action = if was_active {
            promote_pending(&mut inner)
        } else {
            None
        };
        self.changed.notify_all();
        Ok(action)
    }

    pub fn current_payload(
        &self,
        take_ownership_id: &TakeOwnershipId,
    ) -> Result<Option<TranscriptUpdatedPayload>, CoordinatorError> {
        let inner = self.lock()?;
        let live = [inner.pending.as_ref(), inner.active.as_ref()]
            .into_iter()
            .flatten()
            .find(|entry| entry.job.identity.take_ownership_id == *take_ownership_id)
            .map(|entry| entry.payload.clone());
        Ok(live.or_else(|| {
            inner
                .terminal_history
                .iter()
                .rev()
                .find(|record| record.take_ownership_id == *take_ownership_id)
                .map(|record| record.payload.clone())
        }))
    }

    pub fn generation_floor(
        &self,
        take_ownership_id: &TakeOwnershipId,
    ) -> Result<u64, CoordinatorError> {
        let inner = self.lock()?;
        Ok(inner
            .generation_floor
            .get(take_ownership_id)
            .copied()
            .unwrap_or(0))
    }

    pub fn begin_lifecycle(
        self: &Arc<Self>,
        scope: LifecycleScope,
    ) -> Result<LifecycleBarrier, CoordinatorError> {
        self.begin_barrier(scope, false)
    }

    pub fn begin_shutdown(self: &Arc<Self>) -> Result<LifecycleBarrier, CoordinatorError> {
        self.begin_barrier(LifecycleScope::All, true)
    }

    fn begin_barrier(
        self: &Arc<Self>,
        scope: LifecycleScope,
        shutdown: bool,
    ) -> Result<LifecycleBarrier, CoordinatorError> {
        let mut inner = self.lock()?;
        if shutdown {
            inner.shutting_down = true;
            if let Some(cancel) = &inner.model_operation {
                cancel.cancel();
            }
        }
        inner.next_fence_id = inner
            .next_fence_id
            .checked_add(1)
            .ok_or(CoordinatorError::FenceOverflow)?;
        let fence_id = inner.next_fence_id;
        inner.fences.insert(fence_id, scope.clone());

        let mut actions = Vec::new();
        for location in [Location::Active, Location::Pending] {
            let Some(entry) = entry_mut_opt(&mut inner, location) else {
                continue;
            };
            if !scope.affects(&entry.job) || entry.state == EntryState::Committing {
                continue;
            }
            let cause = if shutdown {
                CancelCause::Shutdown
            } else {
                CancelCause::Lifecycle
            };
            entry.cancel_cause = Some(cause.clone());
            entry.job.cancel.cancel();
            if entry.state == EntryState::Ready {
                entry.state = EntryState::Terminalizing;
                actions.push(JobAction::Terminal(entry.job.clone(), cause.failure()));
            }
        }
        Ok(LifecycleBarrier {
            coordinator: Arc::clone(self),
            fence_id,
            scope,
            actions,
            clear_on_drop: !shutdown,
        })
    }

    pub fn begin_model_operation(
        self: &Arc<Self>,
    ) -> Result<ModelOperationPermit, CoordinatorError> {
        let mut inner = self.lock()?;
        if inner.shutting_down {
            return Err(CoordinatorError::ShuttingDown);
        }
        if inner.model_operation.is_some() {
            return Err(CoordinatorError::ModelOperationBusy);
        }
        let cancel = CancelToken::new();
        inner.model_operation = Some(cancel.clone());
        Ok(ModelOperationPermit {
            coordinator: Arc::clone(self),
            cancel,
        })
    }

    fn lock(&self) -> Result<MutexGuard<'_, Inner>, CoordinatorError> {
        self.inner
            .lock()
            .map_err(|_| CoordinatorError::LockPoisoned)
    }
}

impl LifecycleScope {
    fn affects_frozen(&self, frozen: &FrozenTake) -> bool {
        match self {
            Self::All => true,
            Self::Project(project_id) => frozen.take_ref.project == *project_id,
            Self::Take {
                project_id,
                take_id,
            } => frozen.take_ref.project == *project_id && frozen.take_ref.take == *take_id,
        }
    }
}

#[derive(Debug)]
pub enum ClaimCommitError {
    Coordinator(CoordinatorError),
    NotCurrent,
    Cancelled(CancelCause),
    Validation(TranscriptFailureSummary),
}

pub struct LifecycleBarrier {
    coordinator: Arc<TranscriptionCoordinator>,
    fence_id: u64,
    scope: LifecycleScope,
    actions: Vec<JobAction>,
    clear_on_drop: bool,
}

impl LifecycleBarrier {
    pub fn take_actions(&mut self) -> Vec<JobAction> {
        std::mem::take(&mut self.actions)
    }

    /// Wait only after terminal actions returned by `take_actions` have been
    /// executed. No Project/ring/spool/cache lock may be held by the caller.
    pub fn wait(&self) -> Result<(), CoordinatorError> {
        let mut inner = self.coordinator.lock()?;
        while entries(&inner).any(|entry| self.scope.affects(&entry.job))
            || (!self.clear_on_drop && inner.model_operation.is_some())
        {
            // The matching entry is still protected by inner. Completion cannot take
            // this mutex until the condition-variable wait atomically releases it.
            #[cfg(test)]
            if let Some(entered) = tests::FENCE_WAIT.take() {
                let _ = entered.send(());
            }
            inner = self
                .coordinator
                .changed
                .wait(inner)
                .map_err(|_| CoordinatorError::LockPoisoned)?;
        }
        Ok(())
    }
}

impl Drop for LifecycleBarrier {
    fn drop(&mut self) {
        if !self.clear_on_drop {
            return;
        }
        if let Ok(mut inner) = self.coordinator.inner.lock() {
            inner.fences.remove(&self.fence_id);
            self.coordinator.changed.notify_all();
        }
    }
}

pub struct ModelOperationPermit {
    coordinator: Arc<TranscriptionCoordinator>,
    cancel: CancelToken,
}

impl ModelOperationPermit {
    pub fn cancel_token(&self) -> &CancelToken {
        &self.cancel
    }
}

impl Drop for ModelOperationPermit {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.coordinator.inner.lock() {
            if inner
                .model_operation
                .as_ref()
                .is_some_and(|active| active.same_instance(&self.cancel))
            {
                inner.model_operation = None;
                self.coordinator.changed.notify_all();
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Location {
    Active,
    Pending,
}

fn entries(inner: &Inner) -> impl Iterator<Item = &Entry> {
    [inner.active.as_ref(), inner.pending.as_ref()]
        .into_iter()
        .flatten()
}

fn locate(inner: &Inner, identity: &JobIdentity) -> Option<Location> {
    if inner
        .active
        .as_ref()
        .is_some_and(|entry| entry.job.identity == *identity)
    {
        Some(Location::Active)
    } else if inner
        .pending
        .as_ref()
        .is_some_and(|entry| entry.job.identity == *identity)
    {
        Some(Location::Pending)
    } else {
        None
    }
}

fn entry_ref(inner: &Inner, location: Location) -> &Entry {
    match location {
        Location::Active => inner.active.as_ref().expect("located active entry"),
        Location::Pending => inner.pending.as_ref().expect("located pending entry"),
    }
}

fn entry_mut(inner: &mut Inner, location: Location) -> &mut Entry {
    match location {
        Location::Active => inner.active.as_mut().expect("located active entry"),
        Location::Pending => inner.pending.as_mut().expect("located pending entry"),
    }
}

fn entry_mut_opt(inner: &mut Inner, location: Location) -> Option<&mut Entry> {
    match location {
        Location::Active => inner.active.as_mut(),
        Location::Pending => inner.pending.as_mut(),
    }
}

fn remember_terminal(
    inner: &mut Inner,
    take_ownership_id: TakeOwnershipId,
    payload: TranscriptUpdatedPayload,
) {
    inner
        .terminal_history
        .retain(|existing| existing.take_ownership_id != take_ownership_id);
    inner.terminal_history.push_back(TerminalRecord {
        take_ownership_id,
        payload,
    });
    while inner.terminal_history.len() > TERMINAL_HISTORY_LIMIT {
        inner.terminal_history.pop_front();
    }
}

fn remove_at(inner: &mut Inner, location: Location) -> Option<JobAction> {
    match location {
        Location::Active => {
            inner.active.take();
            None
        }
        Location::Pending => {
            inner.pending.take();
            None
        }
    }
}

fn promote_pending(inner: &mut Inner) -> Option<JobAction> {
    if inner.active.is_some() {
        return None;
    }
    let mut entry = inner.pending.take()?;
    let action = match entry.state {
        EntryState::Admitting | EntryState::PublishingInitial | EntryState::Terminalizing => None,
        EntryState::Ready => {
            if let Some(cause) = entry.cancel_cause.clone() {
                entry.state = EntryState::Terminalizing;
                Some(JobAction::Terminal(entry.job.clone(), cause.failure()))
            } else {
                entry.state = EntryState::Running;
                Some(JobAction::Run(entry.job.clone()))
            }
        }
        EntryState::Running | EntryState::Committing => None,
    };
    inner.active = Some(entry);
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeaxis::{DurationMs, Seq};
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    fn coordinator() -> Arc<TranscriptionCoordinator> {
        Arc::new(TranscriptionCoordinator::new(PathBuf::from(
            "fixed-sidecar",
        )))
    }

    fn frozen(project: u64, segment: u64, take: u64, generation: u64) -> FrozenTake {
        FrozenTake {
            take_ref: TakeRef {
                project,
                segment,
                take,
            },
            take_ownership_id: TakeOwnershipId::fixture(
                (u128::from(project) << 64) | u128::from(take) + 1,
            ),
            project_dir: PathBuf::from(format!("project-{project}")),
            media_revision: TakeMediaRevision {
                project_id: project.to_string(),
                take_id: take.to_string(),
                media_generation: generation,
                first_seq: Seq(10),
                last_seq: Seq(10),
                gop_count: 1,
                duration_ms: DurationMs(1000),
            },
            media_source_id: "00".repeat(16),
        }
    }

    fn admit(
        coordinator: &Arc<TranscriptionCoordinator>,
        frozen: FrozenTake,
        persisted: u64,
    ) -> (TranscriptionJob, Option<JobAction>) {
        let admission = coordinator.reserve(frozen, persisted, None).unwrap();
        assert!(coordinator
            .finish_admission(&admission.job.identity, true)
            .unwrap()
            .is_none());
        assert!(coordinator
            .begin_initial_publication(&admission.job.identity)
            .unwrap()
            .is_some());
        let publication = coordinator
            .finish_initial_publication(&admission.job.identity)
            .unwrap();
        (admission.job, publication.action)
    }

    #[test]
    fn capacity_is_one_active_plus_one_pending_without_waiter_threads() {
        let c = coordinator();
        let (first, first_action) = admit(&c, frozen(1, 1, 1, 1), 0);
        assert!(matches!(first_action, Some(JobAction::Run(_))));
        let (second, second_action) = admit(&c, frozen(1, 1, 2, 1), 0);
        assert!(second_action.is_none());
        assert_eq!(
            c.reserve(frozen(1, 1, 3, 1), 0, None).unwrap_err(),
            CoordinatorError::Capacity
        );
        assert!(first.cancel.is_cancelled() == false);
        assert!(second.cancel.is_cancelled() == false);
    }

    #[test]
    fn pending_cancel_clears_only_that_attempt_and_never_auto_requeues() {
        let c = coordinator();
        let (active, _) = admit(&c, frozen(1, 1, 1, 1), 0);
        let (pending, _) = admit(&c, frozen(1, 1, 2, 1), 0);
        let outcome = c
            .request_cancel(
                1,
                2,
                &pending.identity.take_ownership_id,
                pending.identity.generation,
                &pending.identity.run_id,
            )
            .unwrap();
        assert!(matches!(outcome.action, Some(JobAction::Terminal(_, _))));
        let next = c.complete(&pending.identity).unwrap();
        assert!(next.is_none());
        assert!(c
            .current_payload(&pending.identity.take_ownership_id)
            .unwrap()
            .is_none());
        assert!(c
            .current_payload(&active.identity.take_ownership_id)
            .unwrap()
            .is_some());
        assert!(!active.cancel.is_cancelled());
    }

    #[test]
    fn hold_preempts_active_and_removes_pending_without_restart() {
        let c = coordinator();
        let (active, _) = admit(&c, frozen(1, 1, 1, 1), 0);
        let (pending, _) = admit(&c, frozen(1, 1, 2, 1), 0);
        let actions = c.preempt_for_hold().unwrap();
        assert!(active.cancel.is_cancelled());
        assert!(pending.cancel.is_cancelled());
        assert_eq!(actions.len(), 1);
        assert!(
            matches!(&actions[0], JobAction::Terminal(_, failure) if failure.code == "preempted")
        );
        c.complete(&pending.identity).unwrap();
        assert!(c.complete(&active.identity).unwrap().is_none());
        assert!(c
            .current_payload(&active.identity.take_ownership_id)
            .unwrap()
            .is_none());
        assert!(c
            .current_payload(&pending.identity.take_ownership_id)
            .unwrap()
            .is_none());
    }

    #[test]
    fn initial_publication_linearizes_before_reentrant_preemption() {
        let c = coordinator();
        let admission = c.reserve(frozen(1, 1, 1, 1), 0, None).unwrap();
        assert!(c
            .finish_admission(&admission.job.identity, true)
            .unwrap()
            .is_none());

        let queued = c
            .begin_initial_publication(&admission.job.identity)
            .unwrap()
            .unwrap();
        assert_eq!(queued.phase, Some(TranscriptPhase::Queued));
        assert!(c.preempt_for_hold().unwrap().is_empty());

        let publication = c
            .finish_initial_publication(&admission.job.identity)
            .unwrap();
        assert_eq!(publication.payload.status, TranscriptStatus::Failed);
        assert_eq!(
            publication
                .payload
                .error
                .as_ref()
                .map(|failure| failure.code.as_str()),
            Some("preempted")
        );
        assert!(matches!(
            publication.action,
            Some(JobAction::Terminal(_, ref failure)) if failure.code == "preempted"
        ));
    }

    #[test]
    fn preemption_before_initial_publication_suppresses_queued_event() {
        let c = coordinator();
        let admission = c.reserve(frozen(1, 1, 1, 1), 0, None).unwrap();
        c.finish_admission(&admission.job.identity, true).unwrap();
        assert!(c.preempt_for_hold().unwrap().is_empty());
        assert!(c
            .begin_initial_publication(&admission.job.identity)
            .unwrap()
            .is_none());
        let publication = c
            .finish_initial_publication(&admission.job.identity)
            .unwrap();
        assert_eq!(publication.payload.status, TranscriptStatus::Failed);
        assert!(matches!(
            publication.action,
            Some(JobAction::Terminal(_, _))
        ));
    }

    #[test]
    fn reconstructed_coordinators_mint_restart_unique_run_ids() {
        let first = coordinator().reserve(frozen(1, 1, 1, 1), 0, None).unwrap();
        let second = coordinator().reserve(frozen(1, 1, 1, 1), 0, None).unwrap();
        assert_eq!(
            first.job.identity.generation,
            second.job.identity.generation
        );
        assert_ne!(first.job.identity.run_id, second.job.identity.run_id);
    }

    #[test]
    fn persisted_and_in_memory_generation_floors_are_monotonic_and_checked() {
        let c = coordinator();
        let first = c.reserve(frozen(1, 1, 1, 1), 7, None).unwrap();
        assert_eq!(first.job.identity.generation, 8);
        c.finish_admission(&first.job.identity, false).unwrap();
        let second = c.reserve(frozen(1, 1, 1, 1), 2, None).unwrap();
        assert_eq!(second.job.identity.generation, 9);
        c.finish_admission(&second.job.identity, false).unwrap();

        let overflow = c.reserve(frozen(1, 1, 2, 1), u64::MAX, None);
        assert_eq!(overflow.unwrap_err(), CoordinatorError::GenerationOverflow);
    }

    #[test]
    fn old_attempt_cannot_cancel_a_replacement() {
        let c = coordinator();
        let (old, _) = admit(&c, frozen(1, 1, 1, 1), 0);
        c.complete(&old.identity).unwrap();
        let (new, _) = admit(&c, frozen(1, 1, 1, 2), old.identity.generation);
        assert_eq!(
            c.request_cancel(
                1,
                1,
                &old.identity.take_ownership_id,
                old.identity.generation,
                &old.identity.run_id,
            )
            .unwrap_err(),
            CoordinatorError::StaleAttempt
        );
        assert!(!new.cancel.is_cancelled());
    }

    #[test]
    fn completed_terminal_outcome_remains_reportable_without_splicing_floors() {
        let c = coordinator();
        let (job, _) = admit(&c, frozen(1, 1, 1, 1), 4);
        let failure = TranscriptFailureSummary {
            code: "transcript-install-failed".into(),
            message: "Install failed.".into(),
        };
        c.set_failure(&job.identity, failure.clone()).unwrap();
        c.complete(&job.identity).unwrap();
        let payload = c
            .current_payload(&job.identity.take_ownership_id)
            .unwrap()
            .unwrap();
        assert_eq!(payload.generation, 5);
        assert_eq!(payload.active_run_id, Some(job.identity.run_id));
        assert_eq!(payload.error, Some(failure));
    }

    #[test]
    fn reused_numeric_target_and_same_source_get_fresh_generation_and_no_old_history() {
        let c = coordinator();
        let old_frozen = frozen(1, 1, 1, 1);
        let shared_source = old_frozen.media_source_id.clone();
        let old_owner = old_frozen.take_ownership_id.clone();
        let (old, _) = admit(&c, old_frozen, 0);
        c.set_failure(
            &old.identity,
            TranscriptFailureSummary {
                code: "engine-failed".into(),
                message: "Old take failed.".into(),
            },
        )
        .unwrap();
        c.complete(&old.identity).unwrap();

        let mut replacement = frozen(1, 1, 1, 1);
        replacement.take_ownership_id = TakeOwnershipId::fixture(0xfeed);
        assert_eq!(replacement.media_source_id, shared_source);
        assert!(c
            .current_payload(&replacement.take_ownership_id)
            .unwrap()
            .is_none());
        assert_eq!(
            c.generation_floor(&replacement.take_ownership_id).unwrap(),
            0
        );

        let admitted = c.reserve(replacement.clone(), 0, None).unwrap();
        assert_eq!(admitted.job.identity.generation, 1);
        assert_ne!(admitted.job.identity.take_ownership_id, old_owner);
        assert_eq!(
            c.current_payload(&old_owner)
                .unwrap()
                .unwrap()
                .error
                .unwrap()
                .code,
            "engine-failed"
        );
        assert_eq!(
            c.current_payload(&replacement.take_ownership_id)
                .unwrap()
                .unwrap()
                .status,
            TranscriptStatus::Pending
        );
    }

    #[test]
    fn cancel_before_commit_wins_but_cancel_after_claim_is_too_late() {
        let c = coordinator();
        let (before, _) = admit(&c, frozen(1, 1, 1, 1), 0);
        c.request_cancel(
            1,
            1,
            &before.identity.take_ownership_id,
            before.identity.generation,
            &before.identity.run_id,
        )
        .unwrap();
        assert!(matches!(
            c.claim_commit(&before.identity, || Ok(())),
            Err(ClaimCommitError::Cancelled(CancelCause::User))
        ));
        c.complete(&before.identity).unwrap();

        let (after, _) = admit(&c, frozen(1, 1, 1, 2), 1);
        c.claim_commit(&after.identity, || Ok(())).unwrap();
        assert_eq!(
            c.request_cancel(
                1,
                1,
                &after.identity.take_ownership_id,
                after.identity.generation,
                &after.identity.run_id,
            )
            .unwrap_err(),
            CoordinatorError::CommitClaimed
        );
        assert!(!after.cancel.is_cancelled());
    }

    thread_local! {
        pub(super) static FENCE_WAIT: std::cell::Cell<Option<mpsc::Sender<()>>> = const { std::cell::Cell::new(None) };
    }

    fn wait_with_watchdog(barrier: LifecycleBarrier, entered: Option<mpsc::Sender<()>>) {
        let (tx, rx) = mpsc::channel();
        let waiter = thread::spawn(move || {
            FENCE_WAIT.set(entered);
            let result = barrier.wait();
            drop(barrier);
            let _ = tx.send(result);
        });
        rx.recv_timeout(Duration::from_secs(5))
            .expect("lifecycle barrier did not finish")
            .unwrap();
        waiter.join().unwrap();
    }

    #[test]
    fn lifecycle_fence_waits_for_matching_work_but_not_unrelated_work() {
        let c = coordinator();
        let (active, _) = admit(&c, frozen(1, 1, 1, 1), 0);
        let barrier = c.begin_lifecycle(LifecycleScope::Project(2)).unwrap();
        wait_with_watchdog(barrier, None);
        assert!(!active.cancel.is_cancelled());

        let mut barrier = c
            .begin_lifecycle(LifecycleScope::Take {
                project_id: 1,
                take_id: 1,
            })
            .unwrap();
        assert!(active.cancel.is_cancelled());
        assert!(barrier.take_actions().is_empty());
        let c2 = Arc::clone(&c);
        let id = active.identity.clone();
        let (entered, waiting) = mpsc::channel();
        let completion = thread::spawn(move || {
            waiting
                .recv_timeout(Duration::from_secs(5))
                .expect("fence never waited for matching work");
            c2.complete(&id).unwrap()
        });
        wait_with_watchdog(barrier, Some(entered));
        completion.join().unwrap();
    }

    #[test]
    fn overlapping_fences_do_not_clear_each_other() {
        let c = coordinator();
        let first = c.begin_lifecycle(LifecycleScope::Project(1)).unwrap();
        let second = c.begin_lifecycle(LifecycleScope::Project(1)).unwrap();
        drop(first);
        assert_eq!(
            c.reserve(frozen(1, 1, 1, 1), 0, None).unwrap_err(),
            CoordinatorError::LifecycleBlocked
        );
        drop(second);
        assert!(c.reserve(frozen(1, 1, 1, 1), 0, None).is_ok());
    }

    #[test]
    fn commit_validation_runs_before_state_changes_to_committing() {
        let c = coordinator();
        let (job, _) = admit(&c, frozen(1, 1, 1, 1), 0);
        let failure = TranscriptFailureSummary {
            code: "stale-media-revision".into(),
            message: "The take changed.".into(),
        };
        assert!(matches!(
            c.claim_commit(&job.identity, || Err(failure.clone())),
            Err(ClaimCommitError::Validation(actual)) if actual == failure
        ));
        c.request_cancel(
            1,
            1,
            &job.identity.take_ownership_id,
            job.identity.generation,
            &job.identity.run_id,
        )
        .unwrap();
    }

    #[test]
    fn model_operations_are_bounded_and_shutdown_cancels_them() {
        let c = coordinator();
        let permit = c.begin_model_operation().unwrap();
        assert!(matches!(
            c.begin_model_operation(),
            Err(CoordinatorError::ModelOperationBusy)
        ));
        let barrier = c.begin_shutdown().unwrap();
        assert!(permit.cancel_token().is_cancelled());
        drop(permit);
        wait_with_watchdog(barrier, None);
        assert_eq!(
            c.reserve(frozen(1, 1, 1, 1), 0, None).unwrap_err(),
            CoordinatorError::ShuttingDown
        );
    }
}
