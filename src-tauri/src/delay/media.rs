//! Ring-only Stage transport. No creator resolver or file/cache handle is in scope.
use super::fenced::{History, LiveHistory, ScopedReadPlan};
use super::playhead::{Pilot, Playhead, PlayheadId, PlayheadRegistry, ReaderMode, VerifiedBinding};
use super::wire::{ReadError, Reject, Track};
use crate::stitcher::fmp4::stage;
use tokio::sync::OwnedSemaphorePermit;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Get {
    pub reader: PlayheadId,
    pub revision: u64,
    pub plan_id: u64,
    pub track: Track,
    pub seq: Option<u64>,
}
pub(super) fn rejected(reason: Reject) -> u16 {
    match reason {
        Reject::Denied => 403,
        Reject::Busy | Reject::Unavailable => 503,
        _ => 409,
    }
}
pub(super) fn status(reason: ReadError) -> u16 {
    use ReadError::*;
    match reason {
        Expired | Evicted => 410,
        InvalidMedia | MissingInit | Limit => 422,
        Unavailable | FetchFailed => 503,
        _ => 409,
    }
}
impl Get {
    fn grant<'a>(&self, reg: &'a PlayheadRegistry) -> Result<&'a ScopedReadPlan, u16> {
        if reg.target.reader != Some(self.reader) || reg.target.revision != self.revision {
            return Err(409);
        }
        let active = reg.active.as_ref().ok_or(409u16)?;
        if matches!(active.mode, ReaderMode::Probe) {
            return Err(409);
        }
        if let (ReaderMode::Stage, Some(seq)) = (&active.mode, self.seq) {
            let base = active.decoder.ok_or(409u16)?;
            if !active.trace.permits(base.first_seq, seq, self.track) {
                return Err(409);
            }
        }
        active
            .plans
            .iter()
            .find(|p| {
                p.target == reg.target
                    && p.dto.plan_id == self.plan_id
                    && p.dto.stage.is_some()
                    && self
                        .seq
                        .is_none_or(|seq| (p.dto.first_seq..=p.dto.last_seq).contains(&seq))
            })
            .ok_or(409)
    }
}
impl Playhead {
    fn check_wall(&self, h: &LiveHistory<'_>, plan: &ScopedReadPlan) -> Result<(), ReadError> {
        if let ReaderMode::LookBack(cursor) = &self.mode {
            if h.view.now >= plan.dto.expires_node_ms {
                return Err(ReadError::Expired);
            }
            h.check(&cursor.axis)?;
            if plan.dto.range.axis != cursor.axis
                || plan.dto.range.end_ms > h.wall(self.delay.configured_delay_ms())?
            {
                return Err(ReadError::Gap);
            }
        }
        Ok(())
    }
}
impl Pilot {
    fn media_error(&self, active: &mut Playhead, seq: Option<u64>, reason: ReadError) -> u16 {
        if matches!(active.mode, ReaderMode::Stage) {
            active.failed_get(seq, reason);
        }
        if !matches!(reason, ReadError::Expired | ReadError::Evicted) {
            self.clear_thumb();
            self.clear_live_still();
        }
        status(reason)
    }
    pub(crate) fn reserve(&self) -> Result<OwnedSemaphorePermit, u16> {
        let permit = self.media.clone().try_acquire_owned().map_err(|_| 503u16)?;
        self.media_interrupt
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(permit)
    }
    pub(crate) fn health(&self, binding: &VerifiedBinding) -> Result<(), u16> {
        self.lock(binding, None).map(drop).map_err(rejected)
    }
    pub(crate) fn serve(
        &self,
        get: Get,
        permit: OwnedSemaphorePermit,
        caller: impl Fn() -> Option<VerifiedBinding>,
        after_mux: impl FnOnce(),
    ) -> Result<Vec<u8>, u16> {
        let binding = caller().ok_or(403u16)?;
        let (plan, batch, seq) = {
            let mut reg = self
                .lock_if(&binding, |t| {
                    t.reader == Some(get.reader) && t.revision == get.revision
                })
                .map_err(rejected)?;
            let plan = get.grant(&reg)?.clone();
            let seq = get.seq.unwrap_or(plan.dto.first_seq);
            let h = LiveHistory {
                view: self.feed.view().map_err(status)?,
                target: &plan.target,
                media: &self.media,
            };
            let active = reg.active.as_mut().ok_or(409u16)?;
            let batch = active
                .check_wall(&h, &plan)
                .and_then(|_| h.acquire_reserved(&plan, seq, permit))
                .map_err(|reason| self.media_error(active, get.seq, reason))?;
            drop(h);
            (plan, batch, seq)
        };
        let stage = plan.dto.stage.as_ref().ok_or(409u16)?;
        let row = stage.rows.iter().find(|r| r.seq == seq).ok_or(409u16)?;
        let track = match get.track {
            Track::V => stage::Track::Video,
            Track::A => stage::Track::Audio,
        };
        let result = batch.validate(&plan).and_then(|_| {
            if get.seq.is_some() {
                stage::fragment(
                    track,
                    row.n,
                    stage.origin_ms,
                    plan.proof(seq)?,
                    &batch.row.gop.frames,
                )
            } else {
                let (Some(avc), Some(aac)) =
                    plan.init.header_bytes().ok_or(ReadError::MissingInit)?
                else {
                    return Err(ReadError::MissingInit);
                };
                stage::init(track, &avc, &aac)
            }
        });
        after_mux();
        let caller = caller().ok_or(403u16)?;
        let mut reg = self.lock(&caller, Some(&plan.target)).map_err(rejected)?;
        get.grant(&reg)?;
        let h = LiveHistory {
            view: self.feed.view().map_err(status)?,
            target: &plan.target,
            media: &self.media,
        };
        let active = reg.active.as_mut().ok_or(409u16)?;
        let bytes = active
            .check_wall(&h, &plan)
            .and_then(|_| h.confirm(&plan, seq))
            .and(result)
            .map_err(|reason| self.media_error(active, get.seq, reason))?;
        if matches!(active.mode, ReaderMode::Stage) && get.seq.is_some() {
            let base = active.decoder.ok_or(409u16)?;
            active
                .trace
                .issue(
                    h.view.now,
                    base.first_seq,
                    row,
                    get.plan_id,
                    get.track,
                    bytes.len() as u32,
                )
                .map_err(rejected)?;
        }
        Ok(bytes)
    }
}
