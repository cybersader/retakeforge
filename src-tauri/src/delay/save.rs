//! Save is a read-only client of the pilot. The writer never owns a playback
//! permit and no playback or ingest lock crosses the pin boundary.
use super::fenced::History;
use super::playhead::{Pilot, ReaderMode, VerifiedBinding};
use super::save_store::Store;
use super::save_wire::{
    Code, Disabled, Intent, Reply, Request, SourceMode, MAX_CONCURRENT, MAX_DURATION_MS,
};
use crate::buffer::CodecEpoch;
use crate::clip_library::ClipFolders;
use crate::rtmp::dvr::{AudioOrigin, ReadError};
use crate::stitcher::fmp4::PairedRow;
use std::collections::HashMap;
use std::sync::{atomic::Ordering::Relaxed, Arc, Mutex, OnceLock};
use tokio::sync::Semaphore;
use Code::*;

pub(super) struct Pin {
    pub rows: Vec<PairedRow>,
    pub init: Arc<CodecEpoch>,
    pub origin: AudioOrigin,
}

#[derive(Clone)]
pub(super) struct Service {
    // No playback state or locks go to the disk worker. Readers never wait for init.
    store: Arc<OnceLock<Result<Store, Disabled>>>,
    jobs: Arc<Mutex<HashMap<String, usize>>>,
    // Bound the blocking pool work too, leaving space for concurrent status reads.
    pub dispatch: Arc<Semaphore>,
}

pub(super) struct Job<'a> {
    id: String,
    service: &'a Service,
}
impl Drop for Job<'_> {
    fn drop(&mut self) {
        if let Ok(mut jobs) = self.service.jobs.lock() {
            jobs.remove(&self.id);
        }
    }
}
impl Job<'_> {
    pub fn reserve(&self, bytes: usize) -> Result<(), Reply> {
        // Waiting never makes a part fit that is too large on its own, so it is not "busy".
        if bytes > 16 << 20 {
            return Err(InvalidRange.reject());
        }
        let mut jobs = self.service.jobs.try_lock().map_err(|_| Busy.reject())?;
        if jobs.values().sum::<usize>() + bytes > 24 << 20 {
            return Err(Busy.reject());
        }
        *jobs.get_mut(&self.id).ok_or_else(|| Busy.reject())? = bytes;
        Ok(())
    }

    pub fn reserve_satellite(&self, bytes: usize) -> Result<(), Reply> {
        if bytes > 8 << 20 {
            return Err(InvalidRange.reject());
        }
        let mut jobs = self.service.jobs.try_lock().map_err(|_| Busy.reject())?;
        if jobs.values().sum::<usize>() + bytes > 16 << 20 {
            return Err(Busy.reject());
        }
        *jobs.get_mut(&self.id).ok_or_else(|| Busy.reject())? = bytes;
        Ok(())
    }
}

impl Service {
    pub fn new() -> Self {
        Self {
            store: Arc::default(),
            jobs: Arc::new(Mutex::new(HashMap::new())),
            dispatch: Arc::new(Semaphore::new(4)),
        }
    }

    pub(super) fn shared_handle(&self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            jobs: Arc::clone(&self.jobs),
            dispatch: Arc::clone(&self.dispatch),
        }
    }

    pub(super) fn is_in_progress(&self, id: &str) -> Result<bool, Reply> {
        let jobs = self.jobs.try_lock().map_err(|_| Busy.reject())?;
        Ok(jobs.contains_key(id))
    }

    pub(super) fn admit_satellite(&self, id: &str) -> Result<Job<'_>, Reply> {
        if self.dispatch.available_permits() < 2 {
            return Err(Busy.reject());
        }
        let mut jobs = self.jobs.try_lock().map_err(|_| Busy.reject())?;
        if jobs.contains_key(id) {
            return Err(Reply::InProgress {
                operation_id: id.into(),
            });
        }
        let satellite_limit = (MAX_CONCURRENT as usize).saturating_sub(1);
        if jobs.len() >= satellite_limit {
            return Err(Busy.reject());
        }
        jobs.insert(id.into(), 0);
        Ok(Job {
            id: id.into(),
            service: self,
        })
    }

    #[cfg(test)]
    pub fn for_test(store: Store) -> Self {
        Self {
            store: Arc::new(OnceLock::from(Ok(store))),
            ..Self::new()
        }
    }

    #[cfg(all(test, target_os = "linux"))]
    pub fn unavailable(reason: Disabled) -> Self {
        Self {
            store: Arc::new(OnceLock::from(Err(reason))),
            ..Self::new()
        }
    }

    pub(super) fn initialize(
        &self,
        open: impl FnOnce() -> Result<Store, Disabled> + Send + 'static,
    ) -> tauri::async_runtime::JoinHandle<()> {
        let store = self.store.clone();
        tauri::async_runtime::spawn(async move {
            let result = tokio::task::spawn_blocking(open)
                .await
                .unwrap_or(Err(Disabled::LibraryInvalid));
            let _ = store.set(result);
        })
    }

    pub(super) fn library(&self) -> Option<&Result<Store, Disabled>> {
        self.store.get()
    }

    pub fn admit(&self, id: &str) -> Result<Job<'_>, Reply> {
        let mut jobs = self.jobs.try_lock().map_err(|_| Busy.reject())?;
        if jobs.contains_key(id) {
            return Err(Reply::InProgress {
                operation_id: id.into(),
            });
        }
        if jobs.len() >= MAX_CONCURRENT as usize {
            return Err(Busy.reject());
        }
        jobs.insert(id.into(), 0);
        Ok(Job {
            id: id.into(),
            service: self,
        })
    }
}

impl Pilot {
    pub(crate) fn configure_saves(&self, folders: ClipFolders) {
        self.saves.initialize(move || Store::configured(folders));
    }

    /// Called inside spawn_blocking. The admission guard belongs to the physical
    /// job, so dropping the IPC future cannot release its budget prematurely.
    pub(super) fn save_step(&self, request: Request, binding: &VerifiedBinding) -> Reply {
        let service = &self.saves;
        let store = match service.store.get() {
            Some(Ok(store)) => Some(store),
            Some(Err(reason)) => return Reply::Disabled { reason: *reason },
            None => None,
        };
        match (request, store) {
            (Request::Describe {}, store) => {
                let active_saves = match store {
                    None => 0,
                    Some(_) => match service.jobs.try_lock() {
                        Ok(jobs) => jobs.len() as u32,
                        Err(_) => return Busy.reject(),
                    },
                };
                Reply::Ready {
                    default_duration_ms: 6000,
                    max_duration_ms: MAX_DURATION_MS,
                    max_concurrent: MAX_CONCURRENT,
                    active_saves,
                    library_ready: store.is_some(),
                }
            }
            (_, None) => Reply::Rejected {
                code: NotReady,
                message: "Save library is starting up".into(),
                earliest_ms: None,
                wall_ms: None,
            },
            (Request::Status { operation_id }, Some(store)) => {
                match service.jobs.try_lock() {
                    Err(_) => return Busy.reject(),
                    Ok(jobs) if jobs.contains_key(&operation_id) => {
                        return Reply::InProgress { operation_id }
                    }
                    _ => (),
                }
                match store.lookup(&operation_id, None) {
                    Ok(Some(saved)) => saved,
                    Ok(None) => Reply::NotFound { operation_id },
                    Err(e) => Code::from(e).reject(),
                }
            }
            (Request::Save(intent), Some(store)) => {
                if !intent.valid() {
                    // A retry that changed identity but kept its old digest must
                    // never reach receipt lookup, even for an existing Take.
                    if self.registry.try_lock().is_ok_and(|reg| {
                        reg.target.session_id != intent.session_id
                            || reg.active.as_ref().is_some_and(|active| {
                                active.plans.iter().any(|plan| {
                                    plan.dto.range.axis.fence.source_id.to_hex() != intent.source_id
                                })
                            })
                    }) {
                        return StaleSession.reject();
                    }
                    return InvalidRange.reject();
                }
                let job = match service.admit(&intent.operation_id) {
                    Ok(job) => job,
                    Err(reply) => return reply,
                };
                // A committed intent survives both ring eviction and a reboot.
                match store.lookup(&intent.operation_id, Some(&intent)) {
                    Ok(Some(saved)) => return saved,
                    Ok(None) => (),
                    Err(e) => return Code::from(e).reject(),
                }
                let pin = match self.pin(&intent, binding, &job) {
                    Ok(pin) => pin,
                    Err(reply) => return reply,
                };
                store.commit(intent, pin).unwrap_or_else(Code::reject)
            }
        }
    }

    fn pin(&self, intent: &Intent, binding: &VerifiedBinding, job: &Job<'_>) -> Result<Pin, Reply> {
        self.inspect_for_save(binding, intent, |plan, active| {
            if !matches!(
                (&active.mode, intent.source_mode),
                (ReaderMode::Stage, SourceMode::LiveDelay)
                    | (ReaderMode::LookBack(_), SourceMode::LookBack)
            ) {
                return Err(StaleSession.reject());
            }
            let view = self.feed.try_save_view().map_err(|e| match e {
                ReadError::Unavailable => Busy.reject(),
                _ => NotReady.reject(),
            })?;
            let h = super::fenced::LiveHistory {
                view,
                target: &plan.target,
                media: &self.media,
            };
            let axis = &plan.dto.range.axis;
            // The plan can be newer than the press. The same times on another run are other footage.
            if axis.fence.source_id.to_hex() != intent.source_id
                || intent
                    .run
                    .as_ref()
                    .is_some_and(|run| *run != axis.fence.run())
                || h.check(axis).is_err()
                || h.view.now >= plan.dto.expires_node_ms
            {
                return Err(StaleSession.reject());
            }
            let wall = h
                .wall(active.delay.configured_delay_ms())
                .map_err(|_| NotReady.reject())?;
            let coverage = h.coverage(axis).map_err(|_| NotReady.reject())?;
            if coverage.completed_start_ms.is_none_or(|t| t < wall) {
                return Err(NotReady.reject());
            }
            if active.floor.is_held() && active.floor.row().is_none() {
                return Err(NotReady.bounds(None, Some(wall)));
            }
            let floor_start = active.floor.row().map(|r| r.start_ms);
            // Same half-open, complete two-track window as Look-Back. Row zero
            // is decoder preroll, not an eligible first GOP.
            let eligible = &coverage.rows[1..];
            let safe =
                eligible.partition_point(|r| r.next_video_ms <= wall && r.next_audio_ms <= wall);
            let rows = &eligible[..safe];
            let Some(first) = rows.first() else {
                return Err(NotReady.bounds(None, Some(wall)));
            };
            let earliest =
                floor_start.map_or(first.video_ms[0], |start| first.video_ms[0].max(start));
            if earliest > wall {
                return Err(NotReady.bounds(Some(earliest), Some(wall)));
            }
            if intent.start_ms < earliest {
                return Err(Expired.bounds(Some(earliest), Some(wall)));
            }
            if rows
                .last()
                .is_none_or(|r| r.next_video_ms.min(r.next_audio_ms) < intent.end_ms)
            {
                return Err(NotReady.bounds(Some(earliest), Some(wall)));
            }
            let start = rows.partition_point(|r| r.next_video_ms <= intent.start_ms);
            let end = rows.partition_point(|r| r.video_ms[0] < intent.end_ms);
            let selected = &rows[start..end];
            job.reserve(selected.iter().map(|r| r.size).sum())?;
            let init = h.view.init_shared().ok_or_else(|| NotReady.reject())?;
            let mut pinned = Vec::with_capacity(selected.len());
            for proof in selected {
                let payload = h
                    .view
                    .observe(proof, &init)
                    .map_err(|_| NotReady.reject())?;
                pinned.push((proof.clone(), payload));
            }
            Ok(Pin {
                rows: pinned,
                init,
                origin: h.view.audio_origin(),
            })
        })
    }
}
