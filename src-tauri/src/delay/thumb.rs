//! Pull-only history tiles. Lock order: registry, feed view, thumbnail state.
//! The cache never owns a GOP, decoder, file, or worker.
use super::fenced::{RowEvidence, StreamAxis};
use super::media::{rejected, status};
use super::playhead::{Pilot, Playhead, PlayheadId, ReaderMode, Target, VerifiedBinding};
use super::wire::{ReadError, Reject, Reply, SeqRef};
use crate::buffer::SequencedGop;
use base64::Engine;
use std::collections::VecDeque;
use std::sync::{atomic::Ordering::SeqCst, Arc};
use tokio::sync::OwnedSemaphorePermit;
use Reject::*;

pub(crate) const LIVE_STILL_MIN_INTERVAL_MS: u64 = 500;
pub(crate) const LIVE_STILL_MAX_BYTES: usize = 256 << 10;
const LIVE_STILL_EDGE_MAX_AGE_MS: u64 = 3000;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct LiveStill {
    pub seq: u64,
    pub pts_ms: u64,
    pub jpeg: Vec<u8>,
}

pub(crate) struct LiveStillTicket {
    _permit: OwnedSemaphorePermit,
    interrupt: u64,
    cancel: u64,
}

#[derive(Default)]
pub(super) struct LiveStillState {
    last_served_at: Option<u64>,
    cached: Option<CachedLiveStill>,
}

struct CachedLiveStill {
    generation: u64,
    seq: u64,
    pts_ms: u64,
    jpeg: Vec<u8>,
}

impl LiveStillState {
    #[cfg(test)]
    pub(super) fn has_cached(&self) -> bool {
        self.cached.is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThumbGet {
    pub reader: PlayheadId,
    pub revision: u64,
    pub plan_id: u64,
    pub generation: u64,
    pub seq: u64,
}

pub(crate) struct Ticket {
    _permit: OwnedSemaphorePermit,
    interrupt: u64,
    cancel: u64,
}

// The session fixes the first three components of every LRU key. A change
// of target, axis or codec pair discards the entire cache, even on renewal.
pub(super) struct ThumbSession {
    target: Target,
    axis: StreamAxis,
    pair_sha256: String,
    avc_b64: Arc<str>,
    binding: VerifiedBinding,
    verified_binding_at: u64,
    deadline: u64,
    generation: u64,
    plan_id: u64,
    visible: Vec<Arc<RowEvidence>>,
    cache: VecDeque<Tile>,
    bytes: usize,
}
struct Tile {
    seq: u64,
    pts_ms: u64,
    jpeg: Vec<u8>,
}
impl ThumbSession {
    fn hit(&mut self, seq: u64, pts_ms: u64) -> Option<Vec<u8>> {
        let at = self
            .cache
            .iter()
            .position(|t| (t.seq, t.pts_ms) == (seq, pts_ms))?;
        let tile = self.cache.remove(at)?;
        let jpeg = tile.jpeg.clone();
        self.cache.push_back(tile);
        Some(jpeg)
    }
    fn insert(&mut self, tile: Tile) {
        while self.cache.len() >= 64 || self.bytes + tile.jpeg.len() > 4 << 20 {
            let Some(old) = self.cache.pop_front() else {
                return;
            };
            self.bytes -= old.jpeg.len();
        }
        self.bytes += tile.jpeg.len();
        self.cache.push_back(tile);
    }
    #[cfg(test)]
    pub(super) fn usage(&self) -> (usize, usize) {
        (self.cache.len(), self.bytes)
    }
}

impl Pilot {
    pub(super) fn clear_thumb(&self) {
        self.thumb_cancel.fetch_add(1, SeqCst);
        if let Ok(mut slot) = self.thumb.lock() {
            *slot = None;
        }
    }
    pub(super) fn expire_thumb(&self, now: u64) {
        if let Ok(mut slot) = self.thumb.try_lock() {
            if slot.as_ref().is_some_and(|s| now >= s.deadline) {
                self.thumb_cancel.fetch_add(1, SeqCst);
                *slot = None;
            }
        }
    }
    pub(super) fn set_frames(
        &self,
        active: &mut Playhead,
        target: Target,
        basis: Option<u64>,
        generation: u64,
        visible: Vec<SeqRef>,
    ) -> Result<Reply, Reject> {
        if matches!(active.mode, ReaderMode::Probe) {
            return Err(InvalidMode);
        }
        if generation <= active.frames_generation
            || visible.len() > 12
            || visible.is_empty() != basis.is_none()
        {
            return Err(StalePlan);
        }
        if let Some(plan_id) = basis {
            let h = self.history(&target)?;
            let now = h.view.now;
            let plan = active
                .plans
                .iter()
                .find(|p| {
                    p.target == target && p.dto.plan_id == plan_id && p.dto.expires_node_ms > now
                })
                .ok_or(StalePlan)?;
            let axis = &plan.dto.range.axis;
            let wall = h
                .check(axis)
                .and_then(|_| h.wall(active.delay.configured_delay_ms()))
                .map_err(|_| {
                    self.clear_thumb();
                    StalePlan
                })?;
            // Tiles can precede the short media grant. Authorize the entire
            // pair just like replay, even though only the IDR is displayed.
            let rows = h.view.snapshot().map_err(|_| StalePlan)?;
            let mut proofs = Vec::with_capacity(visible.len());
            for (i, key) in visible.iter().enumerate() {
                if visible[..i].contains(key) {
                    return Err(StalePlan);
                }
                let proof = rows
                    .iter()
                    .find(|r| {
                        r.row.seq == key.seq
                            && r.idr
                            && !r.video_ms.is_empty()
                            && r.next_video_ms.max(r.next_audio_ms) <= wall
                    })
                    .ok_or(StalePlan)?;
                proofs.push(proof.clone());
            }
            let header = plan.init.avc_b64.as_deref().ok_or(StalePlan)?;
            let deadline = now.checked_add(1000).ok_or(Unavailable)?;
            let mut slot = self.thumb.lock().map_err(|_| Unavailable)?;
            let old = slot.take().filter(|s| {
                s.target == target
                    && s.axis == *axis
                    && s.pair_sha256 == plan.dto.pair_sha256
                    && now < s.deadline
            });
            // Share one encoded header across tile reads. Only an Arc is taken
            // under the view lock; materialize and validate AVC bytes off-lock.
            let (avc_b64, cache, bytes) = match old {
                Some(s) => (s.avc_b64, s.cache, s.bytes),
                None => (Arc::from(header), VecDeque::new(), 0),
            };
            self.thumb_cancel.fetch_add(1, SeqCst);
            *slot = Some(ThumbSession {
                target: target.clone(),
                axis: axis.clone(),
                pair_sha256: plan.dto.pair_sha256.clone(),
                avc_b64,
                binding: active.binding.clone(),
                verified_binding_at: now,
                deadline,
                generation,
                plan_id,
                visible: proofs,
                cache,
                bytes,
            });
        } else {
            self.clear_thumb();
        }
        active.frames_generation = generation;
        Ok(Reply::FramesSet { target, generation })
    }
    pub(crate) fn reserve_thumb(&self) -> Result<Ticket, u16> {
        let ticket = Ticket {
            _permit: self
                .thumb_permit
                .clone()
                .try_acquire_owned()
                .map_err(|_| 503u16)?,
            interrupt: self.media_interrupt.load(SeqCst),
            cancel: self.thumb_cancel.load(SeqCst),
        };
        self.check_ticket(&ticket)?;
        Ok(ticket)
    }
    fn check_ticket(&self, ticket: &Ticket) -> Result<(), u16> {
        if self.media.available_permits() == 0
            || ticket.interrupt != self.media_interrupt.load(SeqCst)
        {
            return Err(503);
        }
        if ticket.cancel != self.thumb_cancel.load(SeqCst) {
            return Err(409);
        }
        Ok(())
    }

    // Never run the mirror scan here. The native document is checked again by
    // the transport; the last verified binding is only good for this demand.
    fn authorized_tile<T>(
        &self,
        get: ThumbGet,
        ticket: &Ticket,
        f: impl FnOnce(&mut ThumbSession, u64, Arc<SequencedGop>) -> Result<T, u16>,
    ) -> Result<T, u16> {
        self.check_ticket(ticket)?;
        let reg = self.registry.lock().map_err(|_| 503u16)?;
        if reg.target.reader != Some(get.reader) || reg.target.revision != get.revision {
            return Err(409);
        }
        let active = reg.active.as_ref().ok_or(409u16)?;
        let plan = active
            .plans
            .iter()
            .find(|p| {
                p.target == reg.target && p.dto.plan_id == get.plan_id && p.dto.stage.is_some()
            })
            .ok_or(409u16)?;
        let h = self.history(&reg.target).map_err(rejected)?;
        let now = h.view.now;
        if now >= plan.dto.expires_node_ms {
            self.expire_thumb(now);
            return Err(410);
        }
        let wall = h
            .check(&plan.dto.range.axis)
            .and_then(|_| h.wall(active.delay.configured_delay_ms()))
            .map_err(|e| {
                self.clear_thumb();
                status(e)
            })?;
        let mut slot = self.thumb.lock().map_err(|_| 503u16)?;
        let session = slot.as_mut().ok_or(409u16)?;
        if session.target != reg.target
            || session.axis != plan.dto.range.axis
            || session.pair_sha256 != plan.dto.pair_sha256
            || session.generation != get.generation
            || session.plan_id != get.plan_id
        {
            return Err(409);
        }
        if session.binding != active.binding
            || now
                .checked_sub(session.verified_binding_at)
                .is_none_or(|age| age > 1000)
            || now >= session.deadline
        {
            return Err(410);
        }
        let proof = session
            .visible
            .iter()
            .find(|p| p.row.seq == get.seq)
            .ok_or(409u16)?;
        let pts = proof.video_ms[0];
        if proof.next_video_ms.max(proof.next_audio_ms) > wall {
            return Err(409);
        }
        let row = h.view.observe(proof, &plan.init).map_err(status)?;
        self.check_ticket(ticket)?;
        f(session, pts, row)
    }
    pub(crate) fn serve_thumb(
        &self,
        get: ThumbGet,
        ticket: Ticket,
        document: impl Fn() -> bool,
        after_decode: impl FnOnce(),
    ) -> Result<(u64, Vec<u8>), u16> {
        if !document() {
            return Err(403);
        }
        enum Input {
            Hit(Vec<u8>),
            Miss(Arc<SequencedGop>, Arc<str>),
        }
        let (pts, input) = self.authorized_tile(get, &ticket, |session, pts, row| {
            let input = match session.hit(get.seq, pts) {
                Some(bytes) => Input::Hit(bytes),
                None => Input::Miss(row, session.avc_b64.clone()),
            };
            Ok((pts, input))
        })?;
        let check = || self.check_ticket(&ticket);
        check()?;
        let jpeg = match input {
            Input::Hit(bytes) => return Ok((pts, bytes)),
            Input::Miss(row, header) => {
                let frame = row.gop.frames.iter().find(|f| f.is_video).ok_or(422u16)?;
                if frame.data.len() > 1 << 20 || frame.timestamp_ms != pts as u32 {
                    return Err(422);
                }
                let idr = frame.data.clone();
                drop(row);
                let avc = base64::engine::general_purpose::STANDARD
                    .decode(header.as_bytes())
                    .map_err(|_| 422u16)?;
                decode(&avc, &idr, check)?
            }
        };
        after_decode();
        check()?;
        if !document() {
            return Err(403);
        }
        self.authorized_tile(get, &ticket, |session, current, _| {
            if current != pts {
                return Err(409);
            }
            check()?;
            session.insert(Tile {
                seq: get.seq,
                pts_ms: pts,
                jpeg: jpeg.clone(),
            });
            Ok((pts, jpeg))
        })
    }
    pub(super) fn clear_live_still(&self) {
        self.live_still_cancel.fetch_add(1, SeqCst);
        self.live_pass.forget();
        if let Ok(mut slot) = self.live_still.lock() {
            slot.cached = None;
        }
    }
    pub(crate) fn reserve_live_still(&self) -> Result<LiveStillTicket, u16> {
        let ticket = LiveStillTicket {
            _permit: self
                .live_still_permit
                .clone()
                .try_acquire_owned()
                .map_err(|_| 503u16)?,
            interrupt: self.media_interrupt.load(SeqCst),
            cancel: self.live_still_cancel.load(SeqCst),
        };
        self.check_live_still_ticket(&ticket)?;
        Ok(ticket)
    }
    fn check_live_still_ticket(&self, ticket: &LiveStillTicket) -> Result<(), u16> {
        if self.media.available_permits() == 0
            || ticket.interrupt != self.media_interrupt.load(SeqCst)
            || self.saves.dispatch.available_permits() < 4
        {
            return Err(503);
        }
        if ticket.cancel != self.live_still_cancel.load(SeqCst) {
            return Err(409);
        }
        Ok(())
    }
    pub(crate) fn serve_live_still(
        &self,
        ticket: LiveStillTicket,
        caller: impl Fn() -> Option<VerifiedBinding>,
        after_decode: impl FnOnce(),
    ) -> Result<LiveStill, u16> {
        let binding = caller()
            .filter(VerifiedBinding::private_review_allowed)
            .ok_or(403u16)?;
        self.check_live_still_ticket(&ticket)?;
        enum Action {
            Hit(LiveStill),
            Decode {
                generation: u64,
                seq: u64,
                pts_ms: u64,
                row: Arc<SequencedGop>,
                avc_b64: Arc<str>,
            },
        }
        let action = {
            let reg = self.registry.try_lock().map_err(|_| 503u16)?;
            if binding.epoch() != reg.target.binding_epoch
                || reg
                    .active
                    .as_ref()
                    .is_some_and(|a| a.binding.is_hdmi_mirror())
            {
                return Err(403);
            }
            let view = self.feed.try_save_view().map_err(|e| match e {
                ReadError::Unavailable => 503,
                ReadError::SignalLost => 404,
                other => status(other),
            })?;
            let now = view.now;
            let Some((_, arrival)) = view.edge() else {
                return Err(404);
            };
            if now
                .checked_sub(arrival)
                .is_none_or(|age| age >= LIVE_STILL_EDGE_MAX_AGE_MS)
            {
                return Err(404);
            }
            let init = view.init_shared().ok_or(404u16)?;
            let avc_b64 = init.avc_b64.as_deref().ok_or(422u16)?;
            let rows = view.snapshot().map_err(status)?;
            let Some(proof) = rows.iter().rev().find(|r| r.idr && !r.video_ms.is_empty()) else {
                return Err(404);
            };
            let seq = proof.row.seq;
            let pts_ms = proof.video_ms[0];
            let generation = view.generation();
            let mut slot = self.live_still.lock().map_err(|_| 503u16)?;
            if slot
                .last_served_at
                .is_some_and(|prev| now.saturating_sub(prev) < LIVE_STILL_MIN_INTERVAL_MS)
            {
                return Err(429);
            }
            if let Some(jpeg) = slot
                .cached
                .as_ref()
                .filter(|c| {
                    c.generation == generation
                        && c.seq == seq
                        && c.pts_ms == pts_ms
                        && c.jpeg.len() <= LIVE_STILL_MAX_BYTES
                })
                .map(|c| c.jpeg.clone())
            {
                slot.last_served_at = Some(now);
                Action::Hit(LiveStill { seq, pts_ms, jpeg })
            } else {
                let row = view.observe(proof, &init).map_err(status)?;
                Action::Decode {
                    generation,
                    seq,
                    pts_ms,
                    row,
                    avc_b64: Arc::from(avc_b64),
                }
            }
        };
        let check = || self.check_live_still_ticket(&ticket);
        check()?;
        let (generation, seq, pts_ms, jpeg) = match action {
            Action::Hit(still) => return Ok(still),
            Action::Decode {
                generation,
                seq,
                pts_ms,
                row,
                avc_b64,
            } => {
                let frame = row.gop.frames.iter().find(|f| f.is_video).ok_or(422u16)?;
                if frame.data.len() > 1 << 20 || frame.timestamp_ms != pts_ms as u32 {
                    return Err(422);
                }
                let idr = frame.data.clone();
                drop(row);
                let avc = base64::engine::general_purpose::STANDARD
                    .decode(avc_b64.as_bytes())
                    .map_err(|_| 422u16)?;
                let jpeg = decode_live(&avc, &idr, check)?;
                if jpeg.len() > LIVE_STILL_MAX_BYTES {
                    return Err(422);
                }
                (generation, seq, pts_ms, jpeg)
            }
        };
        after_decode();
        check()?;
        let binding = caller()
            .filter(VerifiedBinding::private_review_allowed)
            .ok_or(403u16)?;
        let reg = self.registry.try_lock().map_err(|_| 503u16)?;
        if binding.epoch() != reg.target.binding_epoch
            || reg
                .active
                .as_ref()
                .is_some_and(|a| a.binding.is_hdmi_mirror())
        {
            return Err(403);
        }
        let view = self.feed.try_save_view().map_err(|e| match e {
            ReadError::Unavailable => 503,
            ReadError::SignalLost => 404,
            other => status(other),
        })?;
        if view.generation() != generation
            || !view.edge().is_some_and(|(_, arrival)| {
                view.now
                    .checked_sub(arrival)
                    .is_some_and(|age| age < LIVE_STILL_EDGE_MAX_AGE_MS)
            })
        {
            return Err(409);
        }
        check()?;
        let mut slot = self.live_still.lock().map_err(|_| 503u16)?;
        slot.last_served_at = Some(view.now);
        slot.cached = Some(CachedLiveStill {
            generation,
            seq,
            pts_ms,
            jpeg: jpeg.clone(),
        });
        Ok(LiveStill { seq, pts_ms, jpeg })
    }
}

pub(super) const TILE: (usize, usize) = (192, 108);
pub(super) const POSTER: (usize, usize) = (384, 216);

#[cfg(not(feature = "media-craft"))]
fn decode(_: &[u8], _: &[u8], _: impl Fn() -> Result<(), u16>) -> Result<Vec<u8>, u16> {
    Err(422)
}

#[cfg(not(feature = "media-craft"))]
fn decode_live(_: &[u8], _: &[u8], _: impl Fn() -> Result<(), u16>) -> Result<Vec<u8>, u16> {
    Err(422)
}

#[cfg(not(feature = "media-craft"))]
pub(super) fn decode_saved(
    _: &[u8],
    _: &[u8],
    _: usize,
    _: usize,
    _: impl Fn() -> Result<(), u16>,
) -> Result<Vec<u8>, u16> {
    Err(422)
}

#[cfg(feature = "media-craft")]
fn gate(avc: &[u8], idr: &[u8]) -> Result<(), u16> {
    use crate::rtmp::dvr;
    if avc.len() > 64 << 10 || idr.len() > 1 << 20 {
        return Err(422);
    }
    let config = dvr::avc_config(avc).ok_or(422u16)?;
    if dvr::avc_sample(idr, &config) != Ok(true) {
        return Err(422);
    }
    Ok(())
}

#[cfg(feature = "media-craft")]
pub(super) fn decode(
    avc: &[u8],
    idr: &[u8],
    check: impl Fn() -> Result<(), u16>,
) -> Result<Vec<u8>, u16> {
    gate(avc, idr)?;
    decode_avcc_idr(&avc[5..], &idr[5..], TILE.0, TILE.1, false, check)
}

#[cfg(feature = "media-craft")]
fn decode_live(
    avc: &[u8],
    idr: &[u8],
    check: impl Fn() -> Result<(), u16>,
) -> Result<Vec<u8>, u16> {
    gate(avc, idr)?;
    decode_avcc_idr(&avc[5..], &idr[5..], POSTER.0, POSTER.1, true, check)
}

#[cfg(feature = "media-craft")]
pub(super) fn decode_saved(
    avcc: &[u8],
    idr_avcc: &[u8],
    width: usize,
    height: usize,
    check: impl Fn() -> Result<(), u16>,
) -> Result<Vec<u8>, u16> {
    if avcc.len() + 5 > 64 << 10 || idr_avcc.len() + 5 > 1 << 20 {
        return Err(422);
    }
    let mut avc = Vec::with_capacity(5 + avcc.len());
    avc.extend_from_slice(&[0x17, 0, 0, 0, 0]);
    avc.extend_from_slice(avcc);
    let mut idr = Vec::with_capacity(5 + idr_avcc.len());
    idr.extend_from_slice(&[0x17, 1, 0, 0, 0]);
    idr.extend_from_slice(idr_avcc);
    gate(&avc, &idr)?;
    decode_avcc_idr(avcc, idr_avcc, width, height, width > TILE.0, check)
}

#[cfg(feature = "media-craft")]
fn decode_avcc_idr(
    avcc: &[u8],
    idr_avcc: &[u8],
    out_w: usize,
    out_h: usize,
    box_luma: bool,
    check: impl Fn() -> Result<(), u16>,
) -> Result<Vec<u8>, u16> {
    use craft_media::bitstream::unescape_rbsp;
    use craft_video::h264::decode::{params::Sps, Decoder};
    if out_w == 0 || out_h == 0 || out_w > POSTER.0 || out_h > POSTER.1 {
        return Err(422);
    }
    if avcc.len() < 9 || avcc[5] & 31 != 1 {
        return Err(422);
    }
    let len = u16::from_be_bytes([avcc[6], avcc[7]]) as usize;
    if len < 2 || 8 + len > avcc.len() {
        return Err(422);
    }
    let sps = Sps::parse(&unescape_rbsp(&avcc[9..8 + len])).map_err(|_| 422u16)?;
    if !sps.frame_mbs_only
        || sps.chroma_format_idc != 1
        || sps.bit_depth_luma != 8
        || sps.bit_depth_chroma != 8
        || sps.pic_width_in_mbs > 256
        || sps.pic_height_in_map_units > 256
        || sps.pic_width_in_mbs * sps.pic_height_in_map_units > 256 * 144
    {
        return Err(422);
    }
    check()?;
    let mut decoder = Decoder::with_threads(1);
    decoder.configure_avcc(avcc).map_err(|_| 422u16)?;
    let mut pictures = decoder.decode(idr_avcc, 0).map_err(|_| 422u16)?;
    pictures.extend(decoder.flush());
    check()?;
    if pictures.len() != 1 || decoder.take_error().is_some() {
        return Err(422);
    }
    let pic = &pictures[0];
    let (w, h) = (pic.width as usize, pic.height as usize);
    if !pic.key
        || pic.draft
        || pic.pts != 0
        || w == 0
        || h == 0
        || w > 4096
        || h > 4096
        || pic.chroma_width as usize != w.div_ceil(2)
        || pic.chroma_height as usize != h.div_ceil(2)
    {
        return Err(422);
    }
    let (dw, dh) = if w * out_h > h * out_w {
        (out_w, (h * out_w + w / 2) / w)
    } else {
        ((w * out_h + h / 2) / h, out_h)
    };
    if dw == 0 || dh == 0 {
        return Err(422);
    }
    let mut pixels = [0u8, 128, 128].repeat(out_w * out_h);
    for y in 0..dh {
        if y % 16 == 0 {
            check()?;
        }
        let sy = (2 * y + 1) * h / (2 * dh);
        let y0 = y * h / dh;
        let y1 = (((y + 1) * h).div_ceil(dh)).min(h).max(y0 + 1);
        for x in 0..dw {
            let sx = (2 * x + 1) * w / (2 * dw);
            let luma = if box_luma && (w > dw || h > dh) {
                let x0 = x * w / dw;
                let x1 = (((x + 1) * w).div_ceil(dw)).min(w).max(x0 + 1);
                let mut sum = 0u64;
                let mut count = 0u64;
                for yy in y0..y1 {
                    let row = yy * pic.y_stride;
                    for xx in x0..x1 {
                        sum += u64::from(*pic.y.get(row + xx).ok_or(422u16)?);
                        count += 1;
                    }
                }
                ((sum + count / 2) / count) as u8
            } else {
                *pic.y.get(sy * pic.y_stride + sx).ok_or(422u16)?
            };
            let uv = sy / 2 * pic.uv_stride + sx / 2;
            let mut yuv = [
                luma,
                *pic.u.get(uv).ok_or(422u16)?,
                *pic.v.get(uv).ok_or(422u16)?,
            ];
            if !pic.color.full_range {
                yuv[0] = ((i32::from(yuv[0]) - 16) * 255 / 219).clamp(0, 255) as u8;
                for c in &mut yuv[1..] {
                    *c = ((i32::from(*c) - 128) * 255 / 224 + 128).clamp(0, 255) as u8;
                }
            }
            let offset = ((y + (out_h - dh) / 2) * out_w + x + (out_w - dw) / 2) * 3;
            pixels[offset..offset + 3].copy_from_slice(&yuv);
        }
    }
    check()?;
    let mut jpeg = Vec::new();
    jpeg_encoder::Encoder::new(&mut jpeg, 78)
        .encode(
            &pixels,
            out_w as u16,
            out_h as u16,
            jpeg_encoder::ColorType::Ycbcr,
        )
        .map_err(|_| 422u16)?;
    if !valid_jpeg_sized(&jpeg, out_w, out_h) {
        return Err(422);
    }
    Ok(jpeg)
}

#[cfg(feature = "media-craft")]
pub(super) fn valid_jpeg(jpeg: &[u8]) -> bool {
    valid_jpeg_sized(jpeg, TILE.0, TILE.1)
}

#[cfg(feature = "media-craft")]
pub(super) fn valid_jpeg_sized(jpeg: &[u8], width: usize, height: usize) -> bool {
    let max_bytes = 65536usize.saturating_mul(width * height) / (TILE.0 * TILE.1);
    if jpeg.len() > max_bytes || !jpeg.starts_with(&[0xff, 0xd8]) || !jpeg.ends_with(&[0xff, 0xd9])
    {
        return false;
    }
    let expected = [
        8u8,
        (height >> 8) as u8,
        (height & 0xff) as u8,
        (width >> 8) as u8,
        (width & 0xff) as u8,
        3,
    ];
    let mut rest = &jpeg[2..];
    while let [0xff, marker, hi, lo, payload @ ..] = rest {
        let len = u16::from_be_bytes([*hi, *lo]) as usize;
        if len < 2 || len - 2 > payload.len() {
            return false;
        }
        if *marker == 0xc0 {
            return len == 17 && payload.starts_with(&expected);
        }
        if *marker == 0xda {
            return false;
        }
        rest = &payload[len - 2..];
    }
    false
}
