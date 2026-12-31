//! Private Review shares the durable Save library, never the live reader.
use super::playhead::{Pilot, VerifiedBinding};
use super::review_wire::{Code, Reply, Request, ReviewTakeDto, MIN_TRIM_MS};
use super::save_store::ReviewStoreError;
use crate::buffer::SourceId;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{atomic::Ordering::Relaxed, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReviewGet {
    pub token: SourceId,
    pub take_id: String,
    pub range: Option<ReviewRange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReviewRange {
    From(u64, Option<u64>),
    Suffix(u64),
    Invalid,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MediaError {
    Denied,
    Unsatisfiable(u64),
}

pub(super) struct Dispatch {
    _permit: Option<OwnedSemaphorePermit>,
    already_written: bool,
    release_serial: u64,
    revocation_generation: u64,
    grant_serial: Option<u64>,
}

struct MediaGrant {
    object_sha256: String,
    token: SourceId,
    take_id: String,
    expires_at: Instant,
    bytes: u64,
    on_lone_tv: bool,
}

struct PendingRelease {
    token: SourceId,
    expires_at: Instant,
    generation: u64,
    take: ReviewTakeDto,
    object_sha256: String,
    export_stem: String,
}

#[derive(Default)]
struct Access {
    revocation_generation: u64,
    grant_serial: u64,
    grant: Option<MediaGrant>,
    release_serial: u64,
    release: Option<PendingRelease>,
    exported_dir: Option<PathBuf>,
    finalizing: usize,
    thumb_epoch: u64,
    thumbs: super::take_thumb::Cache,
}

impl Access {
    fn revoke(&mut self) {
        self.revocation_generation = self.revocation_generation.wrapping_add(1);
        self.close_media();
        self.cancel_export();
        self.exported_dir = None;
        self.close_thumbs();
    }

    fn close_thumbs(&mut self) {
        self.thumb_epoch = self.thumb_epoch.wrapping_add(1);
        self.thumbs.clear();
    }

    fn cancel_export(&mut self) {
        self.release_serial = self.release_serial.wrapping_add(1);
        self.release = None;
    }

    fn close_media(&mut self) {
        self.grant_serial = self.grant_serial.wrapping_add(1);
        self.grant = None;
    }

    fn authorize(&self, get: &ReviewGet) -> Result<(u64, String), Code> {
        self.grant
            .as_ref()
            .filter(|g| {
                g.token == get.token && g.take_id == get.take_id && Instant::now() < g.expires_at
            })
            .map(|g| (g.bytes, g.object_sha256.clone()))
            .ok_or(Code::Denied)
    }
}

pub(super) struct Service {
    access: Mutex<Access>,
    dispatch: Arc<Semaphore>,
    heartbeat: Arc<Semaphore>,
    reads: Arc<Semaphore>,
}

// Publication cannot be cancelled, even during receipt sync or the last
// display probe. Release the marker on all exits, including unwinding.
struct Finalizing<'a>(&'a Service);

impl Drop for Finalizing<'_> {
    fn drop(&mut self) {
        self.0
            .access
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .finalizing -= 1;
    }
}

impl Service {
    pub fn new() -> Self {
        Self {
            access: Mutex::default(),
            dispatch: Arc::new(Semaphore::new(2)),
            heartbeat: Arc::new(Semaphore::new(1)),
            reads: Arc::new(Semaphore::new(2)),
        }
    }

    // Observers share the revocation fence, not worker capacity. A pack scan or
    // export must never consume the permit needed to detect a mirrored display.
    pub(super) fn admit_observer(&self, workers: &Arc<Semaphore>) -> Result<Dispatch, Code> {
        let permit = workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Code::Busy)?;
        let access = self.access.lock().map_err(|_| Code::Denied)?;
        Ok(Dispatch {
            _permit: Some(permit),
            already_written: false,
            release_serial: access.release_serial,
            revocation_generation: access.revocation_generation,
            grant_serial: None,
        })
    }

    pub(super) fn is_current(&self, ticket: &Dispatch) -> bool {
        self.access
            .lock()
            .is_ok_and(|access| access.revocation_generation == ticket.revocation_generation)
    }

    pub(super) fn admit_thumb(&self, workers: &Arc<Semaphore>) -> Result<(Dispatch, u64), Code> {
        let permit = workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| Code::Busy)?;
        let access = self.access.lock().map_err(|_| Code::Denied)?;
        let epoch = access.thumb_epoch;
        Ok((
            Dispatch {
                _permit: Some(permit),
                already_written: false,
                release_serial: access.release_serial,
                revocation_generation: access.revocation_generation,
                grant_serial: None,
            },
            epoch,
        ))
    }

    pub(super) fn is_thumb_current(&self, ticket: &Dispatch, epoch: u64) -> bool {
        self.access.lock().is_ok_and(|access| {
            access.revocation_generation == ticket.revocation_generation
                && access.thumb_epoch == epoch
        })
    }

    pub(super) fn close_thumbs(&self) {
        let mut access = self.access.lock().unwrap_or_else(|e| e.into_inner());
        access.close_thumbs();
    }

    #[cfg(test)]
    pub(super) fn thumb_usage(&self) -> (usize, usize) {
        self.access.lock().unwrap().thumbs.usage()
    }

    // Sequence grant changes at admission, before the blocking pool can reorder
    // them. Saturation is not a privacy event and must not touch the grant.
    pub fn admit(&self, request: &Request) -> Result<Dispatch, Code> {
        // Cancel revokes inline before any blocking-pool scheduling. It needs
        // neither a permit nor renewed private-display authority.
        if matches!(request, Request::CancelExport {}) {
            let mut access = self.access.lock().unwrap_or_else(|e| e.into_inner());
            access.cancel_export();
            return Ok(Dispatch {
                _permit: None,
                already_written: access.finalizing != 0,
                release_serial: access.release_serial,
                revocation_generation: access.revocation_generation,
                grant_serial: None,
            });
        }
        if matches!(request, Request::Describe {}) {
            return self.admit_observer(&self.heartbeat);
        }
        let permit = self
            .dispatch
            .clone()
            .try_acquire_owned()
            .map_err(|_| Code::Busy)?;
        let mut access = self.access.lock().map_err(|_| Code::Denied)?;
        // Only opens depend on the selected clip. A privacy heartbeat, list
        // or edit in flight must survive an ordinary playlist advance.
        let grant_serial = matches!(request, Request::OpenMedia { .. }).then(|| {
            access.close_media();
            access.grant_serial
        });
        if matches!(
            request,
            Request::PrepareExport { .. } | Request::SetTrim { .. } | Request::ResetTrim { .. }
        ) {
            access.cancel_export();
        }
        Ok(Dispatch {
            _permit: Some(permit),
            already_written: false,
            release_serial: access.release_serial,
            revocation_generation: access.revocation_generation,
            grant_serial,
        })
    }

    pub fn close_media(&self) {
        let mut access = self.access.lock().unwrap_or_else(|e| e.into_inner());
        access.close_media();
        access.cancel_export();
    }

    #[cfg(test)]
    pub fn expire_release(&self) {
        self.access
            .lock()
            .unwrap()
            .release
            .as_mut()
            .unwrap()
            .expires_at = Instant::now();
    }

    pub fn revoke(&self) {
        if let Ok(mut access) = self.access.lock() {
            access.revoke();
        }
    }

    #[cfg(test)]
    pub fn expire(&self) {
        self.access
            .lock()
            .unwrap()
            .grant
            .as_mut()
            .unwrap()
            .expires_at = Instant::now();
    }
}

impl From<ReviewStoreError> for Code {
    fn from(error: ReviewStoreError) -> Self {
        match error {
            ReviewStoreError::Revoked => Self::Denied,
            ReviewStoreError::NotFound => Self::NotFound,
            ReviewStoreError::InvalidRange => Self::InvalidRange,
            ReviewStoreError::StaleRevision => Self::StaleRevision,
            ReviewStoreError::DiskFull => Self::DiskFull,
            ReviewStoreError::StorageError => Self::StorageError,
        }
    }
}

impl Pilot {
    /// The one rule for clips and everything about them: nothing mirrors this screen, and if it is a
    /// TV without another screen, a person has allowed it.
    pub(crate) fn clips_private(&self, screen: &VerifiedBinding) -> bool {
        screen.private_review_allowed() && (!screen.only_tv() || self.tv_clips.allowed())
    }

    // Lock order: registry then access, just as in Start and detach. Never use
    // lock_owned here: a private observer must not retire a shared playhead.
    // Only atomic publication runs inside. Probe, hash and sync outside.
    /// Fences Private Review on an idle public display reader (`registry.active.is_none()`)
    /// and affirmatively non-mirrored display evidence, while permitting background ingest to continue.
    fn review_access<T>(
        &self,
        binding: Option<VerifiedBinding>,
        ticket: Option<&Dispatch>,
        f: impl FnOnce(&mut Access) -> Result<T, Code>,
    ) -> Result<T, Code> {
        let registry = self.registry.lock().map_err(|_| Code::Denied)?;
        let mut access = self.review.access.lock().map_err(|_| Code::Denied)?;
        if ticket.is_some_and(|t| {
            t.revocation_generation != access.revocation_generation
                || t.grant_serial.is_some_and(|s| s != access.grant_serial)
        }) {
            return Err(Code::Denied);
        }
        let strict = super::require_mirror();
        let lone_tv = binding.as_ref().is_some_and(|b| b.only_tv());
        let reason = if strict
            || binding
                .as_ref()
                .is_some_and(|b| b.trusted() && !b.private_review_allowed())
        {
            Code::MirroredDisplay
        } else if registry.target.binding_epoch == 0
            || !binding.as_ref().is_some_and(|b| b.private_review_allowed())
        {
            Code::Denied
        } else if !binding.is_some_and(|b| self.clips_private(&b)) {
            Code::TvOnlyScreen
        } else if registry.active.is_some() {
            Code::PlaybackActive
        } else {
            // A second screen has joined the TV this clip was opened on.
            if !lone_tv && access.grant.as_ref().is_some_and(|g| g.on_lone_tv) {
                access.close_media();
            }
            return f(&mut access);
        };
        access.revoke();
        Err(reason)
    }

    // Share the display, playback and revocation fence without exposing grants.
    pub(super) fn with_private_output<T>(
        &self,
        binding: Option<VerifiedBinding>,
        ticket: &Dispatch,
        publish: impl FnOnce() -> T,
    ) -> Result<T, Code> {
        self.review_access(binding, Some(ticket), |_| Ok(publish()))
    }

    pub(super) fn with_thumbs<T>(
        &self,
        binding: Option<VerifiedBinding>,
        ticket: &Dispatch,
        epoch: u64,
        action: impl FnOnce(&mut super::take_thumb::Cache) -> T,
    ) -> Result<T, Code> {
        self.review_access(binding, Some(ticket), |access| {
            if access.thumb_epoch != epoch {
                return Err(Code::Busy);
            }
            Ok(action(&mut access.thumbs))
        })
    }

    #[cfg(test)]
    pub(super) fn review_step(
        &self,
        request: Request,
        caller: impl Fn() -> Option<VerifiedBinding>,
    ) -> Reply {
        let ticket = match super::review_admission(Some(self), &request) {
            Ok(ticket) => ticket,
            Err(reply) => return reply,
        };
        self.dispatch_review(ticket, request, caller)
    }

    pub(super) fn dispatch_review(
        &self,
        ticket: Dispatch,
        request: Request,
        caller: impl Fn() -> Option<VerifiedBinding>,
    ) -> Reply {
        if matches!(request, Request::CancelExport {}) {
            // Report the commit state at admission, not when the blocking pool
            // happens to deliver the reply.
            if ticket.already_written {
                return Reply::Rejected {
                    code: Code::StaleRelease,
                    message: "The exported copy was already written and cannot be cancelled."
                        .into(),
                };
            }
            return Reply::ExportCancelled {};
        }
        if matches!(request, Request::Describe {}) {
            return self.describe_screen(&ticket, caller());
        }
        self.review_request(&ticket, request, caller)
            .unwrap_or_else(Code::reject)
    }

    fn describe_screen(&self, ticket: &Dispatch, screen: Option<VerifiedBinding>) -> Reply {
        let only_tv = screen.as_ref().is_some_and(|b| b.only_tv());
        let allowed = self.review_access(screen, Some(ticket), |_| Ok(()));
        match (allowed, self.saves.library()) {
            // Without a working clip folder there is nothing to open or to allow.
            (Ok(()) | Err(Code::TvOnlyScreen), Some(Err(reason))) => Reply::Disabled {
                reason: *reason,
                only_tv,
            },
            (Err(code), _) => code.refuse_describe(only_tv),
            (Ok(()), store) => {
                let store = store.and_then(|s| s.as_ref().ok());
                Reply::Ready {
                    saved_count: store.map_or(0, |s| s.saved_count.load(Relaxed)),
                    min_trim_ms: MIN_TRIM_MS,
                    library_ready: store.is_some(),
                    only_tv,
                }
            }
        }
    }

    fn review_request(
        &self,
        ticket: &Dispatch,
        request: Request,
        caller: impl Fn() -> Option<VerifiedBinding>,
    ) -> Result<Reply, Code> {
        let screen = caller();
        let lone_tv = screen.as_ref().is_some_and(|b| b.only_tv());
        self.review_access(screen, Some(ticket), |_| Ok(()))?;
        let store = match self.saves.library() {
            Some(Err(reason)) => {
                return Ok(Reply::Disabled {
                    reason: *reason,
                    only_tv: lone_tv,
                })
            }
            Some(Ok(store)) => Some(store),
            None => None,
        };
        let ready = || store.ok_or(Code::NotReady);
        let edit = |id: &str, revision, range| {
            let store = ready()?;
            let pending = store.prepare_trim(id, revision, range)?;
            let take = self.review_access(caller(), Some(ticket), |access| {
                access.cancel_export();
                pending.publish().map_err(|e| {
                    if super::save_store::is_disk_full(&e) {
                        Code::DiskFull
                    } else {
                        Code::StorageError
                    }
                })
            })?;
            store.sync_trims().map_err(|e| {
                if super::save_store::is_disk_full(&e) {
                    Code::DiskFull
                } else {
                    Code::StorageError
                }
            })?;
            Ok::<_, Code>(Reply::Trimmed { take })
        };
        let mut grant = None;
        let reply = match request {
            // Answered before this point.
            Request::Describe {} | Request::CloseMedia {} | Request::CancelExport {} => {
                return Err(Code::Denied)
            }
            Request::PrepareExport {
                take_id,
                expected_revision,
            } => {
                let store = ready()?;
                if let Some(message) = store.export_problem() {
                    return Ok(Reply::Rejected {
                        code: Code::ExportUnavailable,
                        message,
                    });
                }
                let (take, suggested_filename, export_stem, export_location, object_sha256) =
                    store.export_details(&take_id, expected_revision)?;
                let token = SourceId::mint().map_err(|_| Code::Denied)?;
                return self.review_access(caller(), Some(ticket), |access| {
                    if access.release_serial != ticket.release_serial
                        || access.grant.as_ref().is_some_and(|g| {
                            g.take_id == take_id && g.object_sha256 != object_sha256
                        })
                    {
                        return Err(Code::StaleRelease);
                    }
                    let reply = Reply::ExportPrepared {
                        release_token: token.to_hex(),
                        take_id,
                        trim_revision: take.trim_revision,
                        trim_start_ms: take.trim_start_ms,
                        trim_end_ms: take.trim_end_ms,
                        duration_ms: take.trim_end_ms - take.trim_start_ms,
                        original_duration_ms: take.duration_ms,
                        trimmed: take.trimmed,
                        audio_origin: take.audio_origin,
                        suggested_filename,
                        export_location,
                    };
                    access.release = Some(PendingRelease {
                        token,
                        take,
                        object_sha256,
                        export_stem,
                        generation: access.revocation_generation,
                        expires_at: Instant::now() + Duration::from_secs(60),
                    });
                    Ok(reply)
                });
            }
            Request::ConfirmExport {
                release_token,
                take_id,
                expected_revision,
                consent_confirmed,
            } => {
                let approved = self.review_access(caller(), Some(ticket), |access| {
                    if access.release_serial != ticket.release_serial {
                        return Err(Code::StaleRelease);
                    }
                    // A delayed confirmation for a superseded dialog must not
                    // consume the token minted for its replacement.
                    let pending = access.release.as_ref().ok_or(Code::StaleRelease)?;
                    if pending.token.to_hex() != release_token
                        || pending.take.take_id != take_id
                        || pending.take.trim_revision != expected_revision
                        || pending.generation != access.revocation_generation
                        || Instant::now() >= pending.expires_at
                    {
                        return Err(Code::StaleRelease);
                    }
                    let pending = access.release.take().ok_or(Code::StaleRelease)?;
                    if !consent_confirmed {
                        return Err(Code::ConsentRequired);
                    }
                    Ok(pending)
                })?;
                let mut export = ready()?.stage_export(
                    &approved.take,
                    &approved.object_sha256,
                    &approved.export_stem,
                )?;
                loop {
                    export.prepare_link()?;
                    let linked = self.review_access(caller(), Some(ticket), |access| {
                        if access.release_serial != ticket.release_serial
                            || Instant::now() >= approved.expires_at
                        {
                            return Err(Code::StaleRelease);
                        }
                        if !export.link()? {
                            return Ok(None);
                        }
                        access.finalizing += 1;
                        Ok(Some(Finalizing(&self.review)))
                    });
                    if let Ok(Some(_finalizing)) = linked {
                        let (reply, folder) = export.finish()?;
                        return self.review_access(caller(), Some(ticket), |access| {
                            access.exported_dir = Some(folder);
                            Ok(reply)
                        });
                    }
                    export.abort_link()?;
                    linked?;
                    export.advance()?;
                }
            }
            Request::OpenExportFolder {} => {
                let store = ready()?;
                let expected = self.review_access(caller(), Some(ticket), |access| {
                    access.exported_dir.clone().ok_or(Code::ExportUnavailable)
                })?;
                let folder = store.verify_pinned_export_folder(&expected)?;
                self.review_access(caller(), Some(ticket), |access| {
                    if access.exported_dir.as_deref() != Some(expected.as_path()) {
                        return Err(Code::ExportUnavailable);
                    }
                    Ok(())
                })?;
                return Ok(open_folder_in_file_manager(&folder));
            }
            Request::List {} => {
                let (takes, broken) = ready()?.list_takes_with_problems(|| {
                    self.review
                        .access
                        .lock()
                        .is_ok_and(|a| a.revocation_generation == ticket.revocation_generation)
                })?;
                Reply::Takes { takes, broken }
            }
            Request::OpenMedia { take_id } => {
                let (take, object_sha256) = ready()?
                    .review_take(&take_id)
                    .map_err(ReviewStoreError::from)?;
                let token = SourceId::mint().map_err(|_| Code::Denied)?;
                grant = Some(MediaGrant {
                    object_sha256,
                    token,
                    take_id: take_id.clone(),
                    expires_at: Instant::now() + Duration::from_secs(120),
                    bytes: take.bytes,
                    on_lone_tv: lone_tv,
                });
                Reply::MediaGrant {
                    take_id,
                    media_token: token.to_hex(),
                    bytes: take.bytes,
                    duration_ms: take.duration_ms,
                }
            }
            Request::SetTrim {
                take_id,
                expected_revision,
                trim_start_ms,
                trim_end_ms,
            } => edit(
                &take_id,
                expected_revision,
                Some((trim_start_ms, trim_end_ms)),
            )?,
            Request::ResetTrim {
                take_id,
                expected_revision,
            } => edit(&take_id, expected_revision, None)?,
        };
        // Start/Stop fences every reply. A newer open or close fences only grants.
        self.review_access(caller(), Some(ticket), |access| {
            if let Some(grant) = grant {
                access.grant = Some(grant);
            }
            Ok(reply)
        })
    }

    // Malformed requests still observe the privacy boundary. In particular a
    // bad Range must not keep an earlier token alive after a display change.
    pub(crate) fn review_error(&self, binding: Option<VerifiedBinding>, status: u16) -> u16 {
        self.review_access(binding, None, |_| Ok(status))
            .unwrap_or(403)
    }

    pub(crate) fn reserve_review(&self) -> Result<OwnedSemaphorePermit, u16> {
        self.review
            .reads
            .clone()
            .try_acquire_owned()
            .map_err(|_| 503)
    }

    pub(crate) fn serve_review(
        &self,
        get: &ReviewGet,
        caller: impl Fn() -> Option<VerifiedBinding>,
    ) -> Result<(u64, Vec<u8>), MediaError> {
        let authorize = || {
            self.review_access(caller(), None, |access| access.authorize(get))
                .map_err(|_| MediaError::Denied)
        };
        let (bytes, hash) = authorize()?;
        let range = match get.range {
            Some(ReviewRange::From(start, end))
                if start < bytes && end.is_none_or(|end| end >= start) =>
            {
                Some((start, end.unwrap_or(bytes - 1).min(bytes - 1)))
            }
            Some(ReviewRange::Suffix(n)) if n > 0 => Some((bytes.saturating_sub(n), bytes - 1)),
            Some(_) => return Err(MediaError::Unsatisfiable(bytes)),
            None => None,
        };
        let Some(Ok(store)) = self.saves.library() else {
            return Err(MediaError::Denied);
        };
        let result = store.read_take_object_range(&get.take_id, &hash, range);
        // Do not return even a partial body if authority changed during the read.
        authorize()?;
        match result {
            Ok((total, data)) if total == bytes => Ok((total, data)),
            _ => Err(MediaError::Denied),
        }
    }
}

fn open_folder_in_file_manager(folder: &Path) -> Reply {
    #[cfg(windows)]
    let program = "explorer.exe";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "linux")]
    let program = "xdg-open";
    #[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
    {
        let _ = folder;
        return Reply::Rejected {
            code: Code::ExportUnavailable,
            message: "Opening the export folder is not supported on this system.".into(),
        };
    }
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    {
        let mut command = retakeforge::host_command::host_command(program);
        command
            .arg(folder)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match command.spawn() {
            Ok(mut child) => {
                let _ = std::thread::Builder::new()
                    .name("rf-open-folder".into())
                    .spawn(move || {
                        let _ = child.wait();
                    });
                Reply::ExportFolderOpened {}
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Reply::Rejected {
                code: Code::ExportUnavailable,
                message: "Could not open the export folder because this computer has no file \
                          manager command for it."
                    .into(),
            },
            Err(_) => Reply::Rejected {
                code: Code::ExportUnavailable,
                message: "Could not open the export folder on this computer.".into(),
            },
        }
    }
}
