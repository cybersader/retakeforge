//! Exclusive, memory-only program tap. No creator resolver, broadcast or pause state.
use crate::buffer::{
    BufferConfig, CodecEpoch, GopBuffer, RingBuffer, RingSnapshotEntry, SequencedGop, SourceId,
};
use crate::video::{Gop, MediaFrame};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

pub const MAX_ROWS: usize = 90;
pub const MAX_BYTES: usize = 128 << 20;
pub const MAX_MS: u64 = 60_000;
/// Longest GOP Stage accepts. Thirty frames at 30000/1001 span exactly 1,001 ms.
pub const MAX_STAGE_GOP_MS: u64 = 1001;
pub const MAX_PENDING: usize = 4 << 20;
const MAX_PACKETS: usize = 256;
const MAX_HEADER: usize = 64 << 10;
const MAX_GOP: u64 = 2000;
// Allow one video dispatch interval for interleaved AAC across an IDR boundary.
const AUDIO_SKEW: u64 = 250;
const SILENCE: u64 = 3000;
/// After a sleep, packets that were already on their way still hold video from before it. A local
/// sender delivers those at once, so everything that arrives this soon after the wake is dropped.
const WAKE_DRAIN: u64 = 1500;
pub type MonoMs = u64;
pub trait Clock: Send + Sync {
    fn now(&self) -> MonoMs;
    /// All the time the computer has slept. `now` may or may not include it, depending on the system.
    fn slept(&self) -> u64 {
        0
    }
}
impl Clock for Instant {
    fn now(&self) -> MonoMs {
        self.elapsed().as_millis().try_into().unwrap_or(u64::MAX)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadError {
    SourceChanged,
    Cleared,
    PublisherChanged,
    SignalLost,
    Gap,
    CodecChanged,
    MissingInit,
    InvalidMedia,
    Limit,
    Evicted,
    Expired,
    FetchFailed,
    Unavailable,
}
use ReadError::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowEvidence {
    pub row: RingSnapshotEntry,
    pub size: usize,
    pub idr: bool,
    pub video_ms: Vec<u64>,
    pub audio_ms: Vec<u64>,
    pub next_video_ms: u64,
    pub next_audio_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioOrigin {
    #[default]
    RealPaired,
    SyntheticSilence,
}

#[derive(Default)]
struct Head {
    audio_origin: AudioOrigin,
    token: Option<u64>,
    generation: u64,
    publisher_epoch: u64,
    codec_epoch: u64,
    last_break: Option<ReadError>,
    edge: Option<(u64, MonoMs)>,
    unsealed_since: Option<MonoMs>,
    init: Option<Arc<CodecEpoch>>,
    rows: VecDeque<Arc<RowEvidence>>,
    failed: bool,
    slept: u64,
    woke: Option<MonoMs>,
}

impl Head {
    fn rotate(&mut self, ring: &RingBuffer, reason: ReadError) -> Result<(), ReadError> {
        self.failed = true;
        let counter = match reason {
            CodecChanged => Some(&mut self.codec_epoch),
            Cleared => None,
            _ => Some(&mut self.publisher_epoch),
        };
        if let Some(value) = counter {
            *value = value.checked_add(1).ok_or(Unavailable)?;
        }
        self.generation = ring.rotate_dvr(self.init.as_deref()).ok_or(Unavailable)?;
        self.rows.clear();
        self.edge = None;
        self.unsealed_since = None;
        self.last_break = Some(reason);
        self.failed = false;
        Ok(())
    }
}

pub fn slept_since(before: u64, now: u64) -> bool {
    now.saturating_sub(before) >= crate::host_sleep::MIN_SLEEP_MS
}

/// How long the newest pictures are kept after the last question for them.
const LIVE_WANTED: u64 = 1500;

pub struct LiveFrame {
    pub n: u64,
    pub ms: u64,
    pub idr: bool,
    /// The FLV packet, as in [`MediaFrame`].
    pub data: Vec<u8>,
}
/// The newest pictures one by one, also those whose interval is not complete yet. Only the live picture on a
/// private screen reads them. Nothing is kept while nobody asks.
#[derive(Default)]
struct Live {
    until: MonoMs,
    generation: u64,
    last: u64,
    frames: VecDeque<Arc<LiveFrame>>,
}
impl Live {
    fn push(&mut self, now: MonoMs, generation: u64, ms: u64, data: &[u8]) {
        if now >= self.until || generation != self.generation {
            self.frames.clear();
            self.generation = generation;
        }
        let idr = data.first() == Some(&0x17);
        if now >= self.until || (self.frames.is_empty() && !idr) {
            return;
        }
        if idr {
            // A reader can still be in the interval before this one, but never further back.
            let previous = self.frames.iter().rposition(|f| f.idr).unwrap_or(0);
            self.frames.drain(..previous);
        }
        self.last += 1;
        self.frames.push_back(Arc::new(LiveFrame {
            n: self.last,
            ms,
            idr,
            data: data.to_vec(),
        }));
    }
}

pub struct DvrFeed {
    ring: RingBuffer,
    /// Locked after `head`, or alone.
    live: Mutex<Live>,
    head: Mutex<Head>,
    clock: Arc<dyn Clock>,
    notify: Option<Box<dyn Fn(FeedNotice) + Send + Sync>>,
}

#[derive(Clone, Copy)]
pub struct FeedNotice {
    pub source_id: SourceId,
    pub generation: u64,
    pub publisher_epoch: u64,
    pub codec_epoch: u64,
    pub invalidate: bool,
    pub sealed: Option<u64>,
}
// Fields drop in declaration order. This notifier follows the head guard, so even
// early returns never call downstream code with a capture lock held.
struct NotifyAfterUnlock<'a> {
    callback: &'a Option<Box<dyn Fn(FeedNotice) + Send + Sync>>,
    notice: Option<FeedNotice>,
}
impl Drop for NotifyAfterUnlock<'_> {
    fn drop(&mut self) {
        if let (Some(callback), Some(notice)) = (self.callback, self.notice) {
            callback(notice);
        }
    }
}

/// One synchronous observation. This guard excludes *all* modifications to the private ring,
/// including eviction. The registry, when needed, must already be locked by the caller.
pub struct View<'a> {
    ring: &'a RingBuffer,
    head: MutexGuard<'a, Head>,
    notify: NotifyAfterUnlock<'a>,
    pub now: MonoMs,
}
impl View<'_> {
    fn notice(&mut self, invalidate: bool, sealed: Option<u64>) {
        self.notify.notice = Some(FeedNotice {
            source_id: self.source(),
            generation: self.generation(),
            publisher_epoch: self.publisher_epoch(),
            codec_epoch: self.codec_epoch(),
            invalidate,
            sealed,
        });
    }
    fn rotate(&mut self, reason: ReadError) -> Result<(), ReadError> {
        self.notice(true, None);
        self.head.rotate(self.ring, reason)
    }
    pub fn source(&self) -> SourceId {
        self.ring.source_id()
    }
    pub fn generation(&self) -> u64 {
        self.head.generation
    }
    pub fn publisher_epoch(&self) -> u64 {
        self.head.publisher_epoch
    }
    pub fn codec_epoch(&self) -> u64 {
        self.head.codec_epoch
    }
    pub fn last_break(&self) -> Option<ReadError> {
        self.head.last_break
    }
    pub fn edge(&self) -> Option<(u64, MonoMs)> {
        self.head.edge
    }
    pub fn bytes(&self) -> usize {
        self.ring.memory_usage()
    }
    pub fn init(&self) -> Option<&CodecEpoch> {
        self.head.init.as_deref()
    }
    pub fn init_shared(&self) -> Option<Arc<CodecEpoch>> {
        self.head.init.clone()
    }
    pub fn audio_origin(&self) -> AudioOrigin {
        self.head.audio_origin
    }
    pub fn snapshot(&self) -> Result<Vec<Arc<RowEvidence>>, ReadError> {
        let snapshot = self
            .ring
            .snapshot_seq_range(0, u64::MAX)
            .map_err(|_| Unavailable)?;
        if self.ring.try_ingest_generation().map_err(|_| Unavailable)? != self.generation() {
            return Err(Cleared);
        }
        if !snapshot.entries.is_empty()
            && (snapshot.codec_epochs.len() != 1 || snapshot.codec_epochs.first() != self.init())
        {
            return Err(CodecChanged);
        }
        if snapshot.entries.len() != self.head.rows.len()
            || snapshot
                .entries
                .iter()
                .zip(&self.head.rows)
                .any(|(row, proof)| row != &proof.row)
        {
            return Err(Gap);
        }
        Ok(self.head.rows.iter().cloned().collect())
    }
    pub fn observe(
        &self,
        proof: &RowEvidence,
        init: &CodecEpoch,
    ) -> Result<Arc<SequencedGop>, ReadError> {
        let row = &proof.row;
        let (item, live) = self
            .ring
            .observe_shared_seq_fenced(row.seq)
            .map_err(|_| Unavailable)?;
        if live != row.generation {
            return Err(self.last_break().unwrap_or(Cleared));
        }
        let item = item.ok_or(Evicted)?;
        if self.head.token.is_none() || self.edge().is_none() {
            return Err(SignalLost);
        }
        if self.init() != Some(init) {
            return Err(CodecChanged);
        }
        if row.seq != item.seq
            || row.source_id != item.source_id
            || row.generation != item.generation
            || row.epoch_id != item.epoch_id
            || row.pts != item.pts
            || row.duration != item.duration
            || row.frame_bounds != item.frame_bounds
            || proof.size != item.payload.gop.total_size()
            || !proof.idr
            || !self.head.rows.iter().any(|stored| stored.as_ref() == proof)
        {
            return Err(InvalidMedia);
        }
        Ok(item.payload)
    }
}

impl DvrFeed {
    pub fn new(source: SourceId, clock: Arc<dyn Clock>) -> Result<Self, ReadError> {
        if source == SourceId::UNPROVEN {
            return Err(Unavailable);
        }
        let head = Head {
            slept: clock.slept(),
            ..Default::default()
        };
        Ok(Self {
            ring: RingBuffer::with_source(
                BufferConfig {
                    max_duration: Duration::from_millis(MAX_MS),
                    max_memory_bytes: MAX_BYTES,
                },
                source,
            ),
            live: Mutex::default(),
            head: Mutex::new(head),
            clock,
            notify: None,
        })
    }
    pub fn with_notices(mut self, notify: impl Fn(FeedNotice) + Send + Sync + 'static) -> Self {
        self.notify = Some(Box::new(notify));
        self
    }
    /// Every reader and the publisher come through here, so nothing can use the old video or add to
    /// it once the computer has slept.
    fn lock(&self) -> Result<View<'_>, ReadError> {
        let mut view = self.guarded_view(self.head.lock().map_err(|_| Unavailable)?)?;
        let slept = self.clock.slept();
        if slept_since(view.head.slept, slept) {
            view.head.slept = slept;
            view.head.woke = Some(view.now);
            view.rotate(SignalLost)?;
        }
        Ok(view)
    }
    pub fn now(&self) -> MonoMs {
        self.clock.now()
    }
    /// Compare two readings with [`slept_since`].
    pub fn slept(&self) -> u64 {
        self.clock.slept()
    }
    fn guarded_view<'a>(&'a self, head: MutexGuard<'a, Head>) -> Result<View<'a>, ReadError> {
        let now = self.clock.now();
        if head.failed || now > (1 << 53) - 1 {
            return Err(Unavailable);
        }
        Ok(View {
            ring: &self.ring,
            head,
            notify: NotifyAfterUnlock {
                callback: &self.notify,
                notice: None,
            },
            now,
        })
    }
    /// A Save never rotates (or waits for) ingest. The caller must check edge freshness.
    pub fn try_save_view(&self) -> Result<View<'_>, ReadError> {
        let view = self.guarded_view(self.head.try_lock().map_err(|_| Unavailable)?)?;
        if view
            .head
            .unsealed_since
            .is_some_and(|t| view.now.saturating_sub(t) >= SILENCE)
            || slept_since(view.head.slept, self.clock.slept())
        {
            return Err(SignalLost);
        }
        Ok(view)
    }
    pub fn view(&self) -> Result<View<'_>, ReadError> {
        let mut view = self.lock()?;
        // Video alone must not keep a stalled two-track interval (or earlier rows) alive.
        // Before the first IDR there is no edge; count from the first staged AAC instead.
        for arrival in [view.head.unsealed_since, view.edge().map(|(_, time)| time)]
            .into_iter()
            .flatten()
        {
            if view.now.checked_sub(arrival).ok_or(Unavailable)? >= SILENCE {
                view.rotate(SignalLost)?;
                break;
            }
        }
        Ok(view)
    }
    /// The pictures after number `after`, or from the newest keyframe on if that place is gone. The newest picture
    /// is always among them. Asking keeps the next ones available for a moment.
    pub fn live_frames(&self, generation: u64, now: MonoMs, after: u64) -> Vec<Arc<LiveFrame>> {
        let Ok(mut live) = self.live.lock() else {
            return Vec::new();
        };
        if now >= live.until {
            live.frames.clear();
        }
        live.until = now.saturating_add(LIVE_WANTED);
        if live.generation != generation {
            return Vec::new();
        }
        let next = live.frames.iter().position(|f| f.n == after + 1);
        let from = match next.filter(|_| after > 0) {
            Some(at) => at,
            None if after > 0 && after == live.last => return Vec::new(),
            None => match live.frames.iter().rposition(|f| f.idr) {
                Some(at) => at,
                None => return Vec::new(),
            },
        };
        live.frames.iter().skip(from).cloned().collect()
    }
    fn offer_live(&self, now: MonoMs, generation: u64, ms: u64, data: &[u8]) {
        if let Ok(mut live) = self.live.lock() {
            live.push(now, generation, ms, data);
        }
    }
    pub fn reset(&self) -> Result<(), ReadError> {
        self.lock()?.rotate(Cleared)
    }
    pub fn publish(self: &Arc<Self>) -> Result<DvrPublisher, ReadError> {
        self.publish_with_audio(AudioOrigin::RealPaired)
    }
    pub fn publish_with_audio(
        self: &Arc<Self>,
        origin: AudioOrigin,
    ) -> Result<DvrPublisher, ReadError> {
        let mut view = self.lock()?;
        if view.head.token.is_some() {
            return Err(Unavailable);
        }
        view.head.init = None;
        view.rotate(PublisherChanged)?;
        let token = view.publisher_epoch();
        view.head.audio_origin = origin;
        view.head.token = Some(token);
        Ok(DvrPublisher {
            feed: self.clone(),
            token,
            generation: view.generation(),
            avc: None,
            aac: None,
            pending: Default::default(),
        })
    }
    fn finish(&self, token: u64) {
        if let Ok(mut view) = self.lock() {
            if view.head.token == Some(token) {
                view.head.token = None;
                view.head.init = None;
                let _ = view.rotate(SignalLost);
            }
        }
    }
}

/// Dropped on EOF, errors, explicit finish and cancellation. Never finalize an unproven tail.
pub struct DvrPublisher {
    feed: Arc<DvrFeed>,
    token: u64,
    generation: u64,
    // Keep parsed constraints paired with the exact header that supplied them.
    avc: Option<(Vec<u8>, AvcConfig)>,
    aac: Option<(Vec<u8>, AacConfig)>,
    pending: Pending,
}
impl Drop for DvrPublisher {
    fn drop(&mut self) {
        self.feed.finish(self.token);
    }
}

struct Packet {
    ms: u64,
    idr: bool,
    frame: MediaFrame,
}
#[derive(Default)]
struct Pending {
    packets: Vec<Packet>,
    bytes: usize,
    last: [Option<u64>; 2],
    last_idr: Option<u64>,
}

impl Pending {
    // Select the nearest era using both tracks, but demand forward movement on each.
    // A wrap is only provable near the boundary, never on an arbitrary regression.
    fn extend(&self, track: usize, raw: u32) -> Result<u64, ReadError> {
        let Some(reference) = self.last.iter().flatten().copied().max() else {
            return Ok(raw.into());
        };
        let delta = raw.wrapping_sub(reference as u32) as i32;
        let time = reference.checked_add_signed(i64::from(delta)).ok_or(Gap)?;
        if delta.unsigned_abs() as u64 > MAX_GOP
            || self.last[track]
                .is_some_and(|last| time <= last || (track == 0 && time - last > 250))
        {
            return Err(Gap);
        }
        if time > (1 << 53) - 1 {
            return Err(Limit);
        }
        Ok(time)
    }
    fn stage(
        &mut self,
        video: bool,
        raw: u32,
        data: &[u8],
        avc: &AvcConfig,
        aac: AacConfig,
    ) -> Result<Option<u64>, ReadError> {
        if data.len() > MAX_PENDING - self.bytes || self.packets.len() >= MAX_PACKETS {
            return Err(Limit);
        }
        let idr = if video {
            avc_sample(data, avc)?
        } else {
            aac_sample(data, aac)?;
            false
        };
        let track = usize::from(!video);
        let ms = self.extend(track, raw)?;
        if let Some(start) = self.last_idr {
            if !video
                && self
                    .packets
                    .iter()
                    .find(|p| p.idr)
                    .is_some_and(|key| ms < key.ms)
            {
                // A leading AAC sample can arrive just after the first IDR. It belongs
                // to no visible interval, but remains evidence for track monotonicity.
                self.last[track] = Some(ms);
                return Ok(None);
            }
            let limit = if video { MAX_GOP } else { MAX_GOP + AUDIO_SKEW };
            if ms.saturating_sub(start) > limit {
                return Err(Gap);
            }
        } else if idr {
            // Audio may have arrived first, including the first AU of the new interval.
            self.packets.retain(|p| p.ms >= ms);
            self.bytes = self.packets.iter().map(|p| p.frame.data.len()).sum();
        } else if video {
            return Ok(None);
        }
        if idr {
            self.last_idr = Some(ms);
        }
        if self.last_idr.is_none()
            && self
                .packets
                .first()
                .is_some_and(|p| ms.saturating_sub(p.ms) > MAX_GOP)
        {
            return Err(Limit);
        }
        self.last[track] = Some(ms);
        self.bytes += data.len();
        self.packets.push(Packet {
            ms,
            idr,
            frame: MediaFrame {
                data: data.to_vec(),
                is_video: video,
                timestamp_ms: raw,
            },
        });
        Ok(video.then_some(ms))
    }
    fn seal(&mut self) -> Result<Option<Sealed>, ReadError> {
        let mut keys = self.packets.iter().filter(|p| p.idr).map(|p| p.ms);
        let (Some(start), Some(end)) = (keys.next(), keys.next()) else {
            return Ok(None);
        };
        let Some(audio_end) = self
            .packets
            .iter()
            .find(|p| !p.frame.is_video && p.ms >= end)
            .map(|p| p.ms)
        else {
            // Later IDRs cannot extend the deadline for the oldest unresolved interval.
            if self.last[0].is_some_and(|ms| ms - start > MAX_GOP + AUDIO_SKEW) {
                return Err(Gap);
            }
            return Ok(None);
        };
        let pts = Duration::from_millis(start);
        let mut gop = Gop::new(pts, pts, Duration::from_millis(end - start));
        let mut video = Vec::new();
        let mut audio = Vec::new();
        let mut next = Vec::new();
        for packet in self.packets.drain(..) {
            if packet.ms >= end {
                next.push(packet);
                continue;
            }
            if packet.ms < start {
                return Err(Gap);
            }
            if packet.frame.is_video {
                video.push(packet.ms);
            } else {
                audio.push(packet.ms);
            }
            self.bytes -= packet.frame.data.len();
            gop.frames.push(packet.frame);
        }
        self.packets = next;
        if video.first() != Some(&start) || audio.is_empty() {
            return Err(Gap);
        }
        Ok(Some(Sealed {
            gop,
            video,
            audio,
            end,
            audio_end,
        }))
    }
}
struct Sealed {
    gop: Gop,
    video: Vec<u64>,
    audio: Vec<u64>,
    end: u64,
    audio_end: u64,
}

impl DvrPublisher {
    pub(super) fn packet_lost(&mut self) -> Result<(), ReadError> {
        let mut view = self.feed.view()?;
        if view.head.token != Some(self.token) {
            return Err(Unavailable);
        }
        self.pending = Pending::default();
        if self.generation == view.generation() {
            view.rotate(Gap)?;
        }
        self.generation = view.generation();
        Ok(())
    }
    pub fn packet(&mut self, video: bool, raw: u32, data: &[u8]) -> Result<(), ReadError> {
        // Check silence before doing any work or refreshing arrival. The connection owns
        // the partial: neither validation, hashing nor copying media holds a capture lock.
        let feed = self.feed.clone();
        let view = feed.view()?;
        if view.head.token != Some(self.token) {
            return Err(Unavailable);
        }
        if view.generation() != self.generation {
            self.generation = view.generation();
            self.pending = Pending::default();
        }
        let arrival = view.now;
        let draining = view
            .head
            .woke
            .is_some_and(|woke| arrival.saturating_sub(woke) < WAKE_DRAIN);
        drop(view);
        if data.get(1) == Some(&0) {
            let previous = if video {
                self.avc.as_ref().map(|(v, _)| v.as_slice())
            } else {
                self.aac.as_ref().map(|(a, _)| a.as_slice())
            };
            if previous == Some(data) {
                return Ok(());
            }
            let changed = previous.is_some();
            let valid = if video {
                self.avc = avc_config(data).map(|cfg| (data.to_vec(), cfg));
                self.avc.is_some()
            } else {
                self.aac = aac_config(data).map(|cfg| (data.to_vec(), cfg));
                self.aac.is_some()
            };
            let init = match (&self.avc, &self.aac) {
                (Some((v, _)), Some((a, _))) => {
                    Some(Arc::new(CodecEpoch::from_headers(0, Some(v), Some(a))))
                }
                _ => None,
            };
            let mut view = feed.view()?;
            if view.head.token != Some(self.token) {
                return Err(Unavailable);
            }
            view.head.init = init;
            if changed || !valid {
                self.pending = Pending::default();
                let reason = if !valid {
                    if data.len() > MAX_HEADER {
                        Limit
                    } else {
                        InvalidMedia
                    }
                } else {
                    CodecChanged
                };
                view.rotate(reason)?;
                self.generation = view.generation();
            }
            return Ok(());
        }
        if draining {
            self.pending = Pending::default();
            return Ok(());
        }
        let (Some((_, avc)), Some((_, aac))) = (&self.avc, &self.aac) else {
            return Ok(());
        };
        let staged = self
            .pending
            .stage(video, raw, data, avc, *aac)
            .and_then(|edge| Ok((edge, self.pending.seal()?)));
        // A validated keyframe that exposed a timing break can open the new era,
        // never close the old one. Copy only after dropping the abandoned partial.
        let reopen = if matches!(staged, Err(Gap)) && video && data.first() == Some(&0x17) {
            self.pending = Pending::default();
            self.pending.stage(true, raw, data, avc, *aac)?
        } else {
            None
        };
        let mut view = feed.view()?;
        if view.head.token != Some(self.token) {
            return Err(Unavailable);
        }
        if view.generation() != self.generation {
            self.pending = Pending::default();
            return Ok(());
        }
        let (edge, sealed) = match staged {
            Ok(value) => value,
            Err(reason) => {
                if reopen.is_none() {
                    self.pending = Pending::default();
                }
                view.rotate(reason)?;
                view.head.edge = reopen.map(|t| (t, arrival));
                view.head.unsealed_since = reopen.map(|_| arrival);
                self.generation = view.generation();
                drop(view);
                if let Some(ms) = reopen {
                    feed.offer_live(arrival, self.generation, ms, data);
                }
                return Ok(());
            }
        };
        if sealed.is_some() || (edge.is_some() && view.edge().is_none()) {
            view.head.unsealed_since = Some(arrival);
        } else if !self.pending.packets.is_empty() {
            view.head.unsealed_since.get_or_insert(arrival);
        }
        if let Some(ms) = edge {
            view.head.edge = Some((ms, arrival));
        }
        if let Some(s) = sealed {
            let size = s.gop.total_size();
            let init = view.init().ok_or(Unavailable)?;
            let Some((row, oldest)) = feed.ring.push_dvr(self.generation, init, s.gop, MAX_ROWS)
            else {
                view.head.failed = true;
                return Err(Unavailable);
            };
            let evicted = view.head.rows.front().is_some_and(|r| r.row.seq < oldest);
            view.notice(evicted, Some(row.seq));
            view.head.rows.retain(|r| r.row.seq >= oldest);
            if view.head.rows.is_empty() {
                if let Some(first) = s.video.first() {
                    tracing::info!(name: "rf.first_gop", frames=s.video.len(), duration_ms=s.end.saturating_sub(*first));
                }
            }
            view.head.rows.push_back(Arc::new(RowEvidence {
                row,
                size,
                idr: true,
                video_ms: s.video,
                audio_ms: s.audio,
                next_video_ms: s.end,
                next_audio_ms: s.audio_end,
            }));
        }
        drop(view);
        if let Some(ms) = edge {
            feed.offer_live(arrival, self.generation, ms, data);
        }
        Ok(())
    }
}

// Read just enough parameter-set syntax to prove usable IDs, PPS -> SPS links,
// a real picture size and supported frame numbering. Never decode sample payloads.
struct Bits<'a> {
    bytes: std::borrow::Cow<'a, [u8]>,
    bit: usize,
}
impl Bits<'_> {
    fn rbsp(src: &[u8], limit: usize) -> Option<Self> {
        let mut bytes = Vec::with_capacity(src.len().min(limit));
        let mut zeros = 0;
        for (i, &b) in src.iter().enumerate() {
            if bytes.len() == limit {
                break;
            }
            if zeros >= 2 && b == 3 {
                if *src.get(i + 1)? > 3 {
                    return None;
                }
                zeros = 0;
                continue;
            }
            zeros = if b == 0 { zeros + 1 } else { 0 };
            bytes.push(b);
        }
        Some(Self {
            bytes: bytes.into(),
            bit: 0,
        })
    }
    fn read(&mut self, n: usize) -> Option<u32> {
        let mut value = 0;
        for _ in 0..n {
            let bit = (*self.bytes.get(self.bit / 8)? >> (7 - self.bit % 8)) & 1;
            value = (value << 1) | u32::from(bit);
            self.bit += 1;
        }
        Some(value)
    }
    fn ue(&mut self, max: u32) -> Option<u32> {
        let mut n = 0;
        while self.read(1)? == 0 {
            n += 1;
            if n > 30 {
                return None;
            }
        }
        let v = (1 << n) - 1 + self.read(n)?;
        (v <= max).then_some(v)
    }
}
// H.264 E.1.1/E.1.2. Consume every advertised VUI branch, including both
// independently optional HRD blocks, before looking for rbsp_trailing_bits.
fn vui(bits: &mut Bits<'_>) -> Option<()> {
    if bits.read(1)? != 0 && bits.read(8)? == 255 {
        bits.read(32)?;
    }
    if bits.read(1)? != 0 {
        bits.read(1)?;
    }
    if bits.read(1)? != 0 {
        bits.read(4)?;
        if bits.read(1)? != 0 {
            bits.read(24)?;
        }
    }
    if bits.read(1)? != 0 {
        bits.ue(5)?;
        bits.ue(5)?;
    }
    if bits.read(1)? != 0 {
        if bits.read(32)? == 0 || bits.read(32)? == 0 {
            return None;
        }
        bits.read(1)?;
    }
    let mut hrd = false;
    for _ in 0..2 {
        if bits.read(1)? != 0 {
            hrd = true;
            let count = bits.ue(31)? + 1;
            bits.read(8)?;
            for _ in 0..count {
                bits.ue(u32::MAX)?;
                bits.ue(u32::MAX)?;
                bits.read(1)?;
            }
            bits.read(20)?;
        }
    }
    if hrd {
        bits.read(1)?;
    }
    bits.read(1)?;
    if bits.read(1)? != 0 {
        bits.read(1)?;
        for _ in 0..6 {
            bits.ue(16)?;
        }
    }
    Some(())
}
#[derive(Clone, Copy)]
struct Sps {
    separate_colour_plane: bool,
    frame_bits: usize,
    frame_only: bool,
    poc_bits: usize,
    delta_poc: bool,
}
#[derive(Clone, Copy)]
struct Pps {
    sps: Sps,
    cabac: bool,
    bottom_poc: bool,
    deblocking: bool,
    redundant_pic: bool,
}
pub struct AvcConfig(Box<[Option<Pps>; 256]>);

fn parse_sps(sps: &[u8]) -> Option<(usize, Sps)> {
    if sps[2] & 3 != 0 || sps[3] == 0 {
        return None;
    }
    let mut bits = Bits::rbsp(&sps[4..], MAX_HEADER)?;
    let id = bits.ue(31)? as usize;
    let mut separate_colour_plane = false;
    match sps[1] {
        66 | 77 | 88 => (),
        100 | 110 | 122 | 244 => {
            separate_colour_plane = bits.ue(3)? == 3 && bits.read(1)? != 0;
            bits.ue(6)?;
            bits.ue(6)?;
            bits.read(1)?;
            // Do not guess at an unsupported custom scaling matrix.
            if bits.read(1)? != 0 {
                return None;
            }
        }
        _ => return None,
    }
    let frame_bits = bits.ue(12)? as usize + 4;
    let mut poc_bits = 0;
    let mut delta_poc = false;
    match bits.ue(2)? {
        0 => poc_bits = bits.ue(12)? as usize + 4,
        1 => {
            delta_poc = bits.read(1)? == 0;
            bits.ue(u32::MAX)?;
            bits.ue(u32::MAX)?;
            for _ in 0..bits.ue(255)? {
                bits.ue(u32::MAX)?;
            }
        }
        _ => (),
    }
    bits.ue(16)?;
    bits.read(1)?;
    bits.ue(4095)?;
    bits.ue(4095)?;
    let frame_only = bits.read(1)? != 0;
    if !frame_only {
        bits.read(1)?;
    }
    bits.read(1)?;
    if bits.read(1)? != 0 {
        for _ in 0..4 {
            bits.ue(65535)?;
        }
    }
    if bits.read(1)? != 0 {
        vui(&mut bits)?;
    }
    if bits.read(1)? != 1 {
        return None;
    }
    let padding = (8 - bits.bit % 8) % 8;
    (bits.read(padding)? == 0 && bits.bit == bits.bytes.len() * 8).then_some((
        id,
        Sps {
            separate_colour_plane,
            frame_bits,
            frame_only,
            poc_bits,
            delta_poc,
        },
    ))
}
fn parse_pps(pps: &[u8], sets: &[Option<Sps>; 32]) -> Option<(usize, Pps)> {
    let mut bits = Bits::rbsp(&pps[1..], MAX_HEADER)?;
    let id = bits.ue(255)? as usize;
    let sps = sets[bits.ue(31)? as usize]?;
    let cabac = bits.read(1)? != 0;
    let bottom_poc = bits.read(1)? != 0;
    bits.ue(0)?; // Pilot does not support flexible macroblock ordering.
    bits.ue(31)?;
    bits.ue(31)?;
    bits.read(3)?;
    bits.ue(102)?;
    bits.ue(102)?;
    bits.ue(24)?;
    let deblocking = bits.read(1)? != 0;
    bits.read(1)?;
    let redundant_pic = bits.read(1)? != 0;
    Some((
        id,
        Pps {
            sps,
            cabac,
            bottom_poc,
            deblocking,
            redundant_pic,
        },
    ))
}

pub fn avc_config(data: &[u8]) -> Option<AvcConfig> {
    if !data.starts_with(&[0x17, 0, 0, 0, 0, 1])
        || !(12..=MAX_HEADER).contains(&data.len())
        || data[9] != 0xff
        || data[10] & 0xe0 != 0xe0
    {
        return None;
    }
    let mut rest = &data[11..];
    let mut sps = [None; 32];
    let mut pps = Box::new([None; 256]);
    for kind in [7, 8] {
        let count = if kind == 7 {
            data[10] & 31
        } else {
            let (&n, r) = rest.split_first()?;
            rest = r;
            n
        };
        if count == 0 {
            return None;
        }
        for _ in 0..count {
            let [a, b, tail @ ..] = rest else {
                return None;
            };
            let n = u16::from_be_bytes([*a, *b]) as usize;
            if n > tail.len()
                || n < if kind == 7 { 5 } else { 2 }
                || tail[0] & 0x9f != kind
                || tail[0] & 0x60 == 0
            {
                return None;
            }
            if kind == 7 {
                if tail[1..4] != data[6..9] {
                    return None;
                }
                let (id, set) = parse_sps(&tail[..n])?;
                if sps[id].replace(set).is_some() {
                    return None;
                }
            } else {
                let (id, set) = parse_pps(&tail[..n], &sps)?;
                if pps[id].replace(set).is_some() {
                    return None;
                }
            }
            rest = &tail[n..];
        }
    }
    // High-profile avcC can carry the three extension fields and zero extension SPSs.
    (rest.is_empty()
        || (matches!(data[6], 100 | 110 | 122 | 144)
            && rest.len() == 4
            && rest[0] & 0xfc == 0xfc
            && rest[1] & 0xf8 == 0xf8
            && rest[2] & 0xf8 == 0xf8
            && rest[3] == 0))
        .then_some(AvcConfig(pps))
}
#[derive(Clone, Copy)]
pub struct AacConfig {
    long: u32,
    short: u32,
}
pub fn aac_config(data: &[u8]) -> Option<AacConfig> {
    if data.len() < 4 || !data.starts_with(&[0xaf, 0]) {
        return None;
    }
    let asc = u16::from_be_bytes([data[2], data[3]]);
    // AAC-LC num_swb for 1024/128 sample windows, indexed by samplingFrequencyIndex.
    const LONG: [u32; 13] = [41, 41, 47, 49, 49, 51, 47, 47, 43, 43, 43, 40, 40];
    const SHORT: [u32; 13] = [12, 12, 12, 14, 14, 14, 15, 15, 15, 15, 15, 15, 15];
    let index = ((asc >> 7) & 15) as usize;
    (matches!(&data[4..], [] | [0x56, 0xe5, 0])
        && asc >> 11 == 2
        && (1..=7).contains(&((asc >> 3) & 15))
        && asc & 7 == 0)
        .then_some(AacConfig {
            long: *LONG.get(index)?,
            short: *SHORT.get(index)?,
        })
}
// Check the raw AAC-LC envelope, not just the FLV type. A raw_data_block
// needs channel data and a final ID_END (111) followed by byte alignment.
fn aac_block(raw: &[u8], config: AacConfig) -> Option<()> {
    let padding = raw.last()?.trailing_zeros() as usize;
    if padding > 7 {
        return None;
    }
    let end = (raw.len() * 8).checked_sub(padding + 3)?;
    let mut bits = Bits {
        bytes: raw.into(),
        bit: end,
    };
    if bits.read(3)? != 7 {
        return None;
    }
    bits.bit = 0;
    // FFmpeg can prepend encoder metadata in fill elements.
    let mut element = bits.read(3)?;
    while element == 6 {
        let mut count = bits.read(4)?;
        if count == 15 {
            count = 14 + bits.read(8)?;
        }
        bits.bit += count as usize * 8;
        element = bits.read(3)?;
    }
    if !matches!(element, 0 | 1 | 3) {
        return None;
    }
    bits.read(4)?; // element_instance_tag
    let shared = element == 1 && bits.read(1)? != 0;
    if !shared {
        bits.read(8)?; // global_gain
    }
    if bits.read(1)? != 0 {
        // ics_reserved_bit
        return None;
    }
    let short = bits.read(2)? == 2;
    bits.read(1)?;
    if short {
        if bits.read(4)? > config.short {
            return None;
        }
        bits.read(7)?; // scale_factor_grouping
    } else if bits.read(6)? > config.long || bits.read(1)? != 0 {
        // max_sfb must fit the long window; no prediction in LC.
        return None;
    }
    // At minimum the channel tool flags must fit, plus a second channel for CPE.
    let remaining = if shared {
        2 + 2 * (8 + 3)
    } else if element == 1 {
        3 + 8 + 11 + 3
    } else {
        3
    };
    (bits.bit + remaining <= end).then_some(())
}
pub fn aac_sample(data: &[u8], config: AacConfig) -> Result<(), ReadError> {
    let [0xaf, 1, raw @ ..] = data else {
        return Err(InvalidMedia);
    };
    aac_block(raw, config).ok_or(InvalidMedia)
}

fn idr_prefix(nal: &[u8], first: bool, config: &AvcConfig) -> Option<()> {
    // Inspect only the slice prefix. Do not copy or decode an entire picture.
    let mut bits = Bits::rbsp(&nal[1..], 64)?;
    let first_mb = bits.ue(u32::MAX)?;
    if (first_mb == 0) != first || !matches!(bits.ue(9)?, 2 | 7) {
        return None;
    }
    let pps = config.0[bits.ue(255)? as usize]?;
    let sps = pps.sps;
    if sps.separate_colour_plane {
        bits.read(2)?;
    }
    if bits.read(sps.frame_bits)? != 0 {
        return None; // IDR frame_num must be zero.
    }
    let field = !sps.frame_only && bits.read(1)? != 0;
    if field {
        bits.read(1)?;
    }
    bits.ue(65535)?; // idr_pic_id
    if sps.poc_bits != 0 {
        bits.read(sps.poc_bits)?;
    } else if sps.delta_poc {
        bits.ue(u32::MAX)?; // signed deltas use the same Exp-Golomb code lengths
    }
    if (sps.poc_bits != 0 || sps.delta_poc) && pps.bottom_poc && !field {
        bits.ue(u32::MAX)?;
    }
    if pps.redundant_pic {
        bits.ue(127)?;
    }
    bits.read(2)?; // IDR reference marking
    bits.ue(u32::MAX)?; // slice_qp_delta
    if pps.deblocking && bits.ue(2)? != 1 {
        bits.ue(12)?;
        bits.ue(12)?;
    }
    if pps.cabac {
        while bits.bit % 8 != 0 {
            if bits.read(1)? != 1 {
                return None;
            }
        }
    }
    // Require slice data before rbsp_stop_one_bit, excluding alignment and zero words.
    let last = bits.bytes.iter().rposition(|&byte| byte != 0)?;
    let last_one = last * 8 + 7 - bits.bytes[last].trailing_zeros() as usize;
    (last_one > bits.bit).then_some(())
}
pub fn avc_sample(data: &[u8], config: &AvcConfig) -> Result<bool, ReadError> {
    if data.len() < 6 || !matches!(data[0], 0x17 | 0x27) || data[1..5] != [1, 0, 0, 0] {
        return Err(InvalidMedia);
    }
    let mut rest = &data[5..];
    let mut slice = None;
    while !rest.is_empty() {
        let [a, b, c, d, payload @ ..] = rest else {
            return Err(InvalidMedia);
        };
        let n = u32::from_be_bytes([*a, *b, *c, *d]) as usize;
        if n < 2 || n > payload.len() || payload[0] & 0x80 != 0 {
            return Err(InvalidMedia);
        }
        match payload[0] & 31 {
            kind @ (1 | 5) => {
                let key = kind == 5;
                if (key && payload[0] & 0x60 == 0) || key != (data[0] == 0x17) {
                    return Err(InvalidMedia);
                }
                if key {
                    idr_prefix(&payload[..n], slice.is_none(), config).ok_or(InvalidMedia)?;
                }
                slice = Some(key);
            }
            6 | 9 | 12 => (),
            _ => return Err(InvalidMedia),
        }
        rest = &payload[n..];
    }
    slice.ok_or(InvalidMedia)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    pub struct Zero;
    impl Clock for Zero {
        fn now(&self) -> u64 {
            0
        }
    }
    pub fn sample(prefix: &[u8]) -> &'static [u8] {
        let mut rest = &include_bytes!("../../tests/fixtures/media-backend.flv")[13..];
        while rest.len() >= 15 {
            let len = u32::from_be_bytes([0, rest[1], rest[2], rest[3]]) as usize;
            let packet = &rest[11..11 + len];
            if packet.starts_with(prefix) {
                return packet;
            }
            rest = &rest[15 + len..];
        }
        panic!("fixture missing {prefix:?}")
    }

    fn feed() -> Arc<DvrFeed> {
        Arc::new(DvrFeed::new(SourceId::from_u128(3).unwrap(), Arc::new(Zero)).unwrap())
    }
    fn begin(feed: &Arc<DvrFeed>) -> DvrPublisher {
        let mut p = feed.publish().unwrap();
        p.packet(true, 0, sample(&[0x17, 0])).unwrap();
        p.packet(false, 0, sample(&[0xaf, 0])).unwrap();
        p
    }
    fn pair(p: &mut DvrPublisher, t: u32, idr: bool) {
        p.packet(true, t, sample(&[if idr { 0x17 } else { 0x27 }, 1]))
            .unwrap();
        p.packet(false, t, sample(&[0xaf, 1])).unwrap();
    }
    #[test]
    fn lease_loss() {
        let feed = feed();
        let mut p = begin(&feed);
        let old = p.token;
        pair(&mut p, 0, true);
        pair(&mut p, 200, true);
        assert!(feed.publish().is_err());
        assert_eq!(feed.view().unwrap().generation(), 1);
        drop(p);
        let view = feed.view().unwrap();
        assert_eq!(view.last_break(), Some(SignalLost));
        assert!(view.snapshot().unwrap().is_empty());
        assert!(view.init().is_none());
        drop(view);
        let mut next = feed.publish().unwrap();
        feed.finish(old);
        pair(&mut next, 0, true);
        pair(&mut next, 200, true);
        let view = feed.view().unwrap();
        assert_eq!(view.generation(), 3);
        assert!(view.edge().is_none());
    }
    #[test]
    fn codec_split() {
        for video in [false, true] {
            let feed = feed();
            let mut p = begin(&feed);
            pair(&mut p, 0, true);
            pair(&mut p, 200, true);
            let original = feed.view().unwrap().init().unwrap().clone();
            let a = sample(&[if video { 0x17 } else { 0xaf }, 0]);
            let mut b = a.to_vec();
            if video {
                b[8] += 1;
                b[16] += 1;
            } else {
                b[3] = 0x90;
                b[2] = 0x12;
            }
            p.packet(video, 200, a).unwrap();
            assert_eq!(feed.view().unwrap().generation(), 1);
            p.packet(video, 200, &b).unwrap();
            let view = feed.view().unwrap();
            assert_eq!(view.codec_epoch(), 1);
            assert_ne!(view.init(), Some(&original));
            assert!(view.snapshot().unwrap().is_empty());
            drop(view);
            p.packet(video, 200, a).unwrap();
            pair(&mut p, 400, true);
            pair(&mut p, 600, true);
            let view = feed.view().unwrap();
            assert_eq!(view.generation(), 3);
            assert_eq!(view.codec_epoch(), 2);
            assert_eq!(view.init(), Some(&original));
            assert_eq!(view.snapshot().unwrap()[0].row.seq, 1);
        }
    }
    #[test]
    fn exact_init() {
        let feed = feed();
        let mut p = begin(&feed);
        let avc = sample(&[0x17, 0]);
        let aac = sample(&[0xaf, 0]);
        assert_eq!(
            feed.view().unwrap().init(),
            Some(&CodecEpoch::from_headers(0, Some(avc), Some(aac)))
        );
        for end in 0..avc.len() {
            assert!(avc_config(&avc[..end]).is_none());
        }
        for index in [13, 29] {
            let mut bad = avc.to_vec();
            bad[index] = 0;
            assert!(avc_config(&bad).is_none());
        }
        assert!(aac_config(&[0xaf, 0, 0, 0]).is_none());
        assert!(aac_sample(&[0xaf, 1, 0xff, 0xf1], aac_config(aac).unwrap()).is_err());
        let config = avc_config(avc).unwrap();
        let mut key = sample(&[0x17, 1]).to_vec();
        assert_eq!(avc_sample(&key, &config), Ok(true));
        // Change only the PPS id in avcC from ue(0) to ue(1), keeping SPS 0.
        let mut other = avc.to_vec();
        other[30..].copy_from_slice(&[0x53, 0x8f, 0x20]);
        assert_eq!(
            avc_sample(&key, &avc_config(&other).unwrap()),
            Err(InvalidMedia)
        );
        key[9] = 0x61;
        assert!(avc_sample(&key, &config).is_err());
        key[9] = 0x65;
        key[4] = 1;
        assert!(avc_sample(&key, &config).is_err());
        p.packet(true, 0, &key).unwrap();
        assert_eq!(feed.view().unwrap().last_break(), Some(InvalidMedia));
        p.packet(true, 0, &avc[..20]).unwrap();
        assert!(feed.view().unwrap().init().is_none());
        pair(&mut p, 0, true);
        pair(&mut p, 200, true);
        assert!(feed.view().unwrap().snapshot().unwrap().is_empty());
    }
    #[test]
    fn aac_band_limits_follow_asc_and_window_sequence() {
        let khz48 = aac_config(sample(&[0xaf, 0])).unwrap();
        let khz96 = aac_config(&[0xaf, 0, 0x10, 0x10]).unwrap();
        // Structural envelopes at and just over the 48 kHz limit. At 96 kHz
        // even the lower count exceeds the available bands (41 long, 12 short).
        for (at_limit, over) in [
            ([0, 0, 0x18, 0x80], [0, 0, 0x19, 0]),    // SCE long: 49/50
            ([0x20, 0, 0x4e, 0], [0x20, 0, 0x4f, 0]), // CPE short: 14/15
            ([0x21, 0x0c, 0x40, 0], [0x21, 0x0c, 0x80, 0]), // shared long
            ([0x21, 0x4e, 0, 0], [0x21, 0x4f, 0, 0]), // shared short
        ] {
            let raw = |[a, b, c, d]: [u8; 4]| [a, b, c, d, 0, 0, 0, 7];
            assert!(aac_block(&raw(at_limit), khz48).is_some());
            assert!(aac_block(&raw(over), khz48).is_none());
            assert!(aac_block(&raw(at_limit), khz96).is_none());
        }
    }
    #[test]
    fn audio_can_lead_a_full_length_video_interval() {
        let f = feed();
        let mut p = begin(&f);
        pair(&mut p, 0, true);
        for t in (250..2000).step_by(250) {
            pair(&mut p, t, false);
        }
        p.packet(false, 2005, sample(&[0xaf, 1])).unwrap();
        p.packet(true, 2000, sample(&[0x17, 1])).unwrap();
        let view = f.view().unwrap();
        assert_eq!(view.generation(), 1);
        let rows = view.snapshot().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].next_video_ms, rows[0].next_audio_ms), (2000, 2005));
        assert!(rows[0].audio_ms.iter().all(|&t| t < 2000));
        drop(view);
        p.packet(false, 4300, sample(&[0xaf, 1])).unwrap();
        assert_eq!(f.view().unwrap().last_break(), Some(Gap));
    }
    #[test]
    fn seal_waits_for_both_successors_and_proves_wrap() {
        let feed = feed();
        let mut p = begin(&feed);
        let key = sample(&[0x17, 1]);
        let audio = sample(&[0xaf, 1]);
        pair(&mut p, u32::MAX - 100, true);
        p.packet(true, 99, key).unwrap();
        assert!(feed.view().unwrap().snapshot().unwrap().is_empty());
        p.packet(false, 98, audio).unwrap();
        assert!(feed.view().unwrap().snapshot().unwrap().is_empty());
        p.packet(false, 119, audio).unwrap();
        // Audio leads this boundary, but is not part of the previous half-open row.
        p.packet(false, 319, audio).unwrap();
        p.packet(true, 299, key).unwrap();
        let rows = feed.view().unwrap().snapshot().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            rows[0].audio_ms,
            [u64::from(u32::MAX) - 100, (1 << 32) + 98]
        );
        assert_eq!(rows[0].next_video_ms, (1 << 32) + 99);
        assert_eq!(rows[1].audio_ms, [(1 << 32) + 119]);
        assert_eq!(rows[1].next_audio_ms, (1 << 32) + 319);
        p.packet(true, 298, key).unwrap();
        assert_eq!(feed.view().unwrap().last_break(), Some(Gap));
    }
    #[test]
    fn breaks_at_gap_regression_and_dropped_packet() {
        for t in [0, 1, 252] {
            let feed = feed();
            let mut p = begin(&feed);
            pair(&mut p, 1, true);
            p.packet(true, t, sample(&[0x27, 1])).unwrap();
            assert_eq!(feed.view().unwrap().last_break(), Some(Gap));
        }
        let feed = feed();
        let mut p = begin(&feed);
        pair(&mut p, 0, true);
        pair(&mut p, 250, true);
        p.packet_lost().unwrap();
        let view = feed.view().unwrap();
        assert_eq!(view.publisher_epoch(), 2);
        assert!(view.snapshot().unwrap().is_empty());
    }
    #[test]
    fn gap_idr_reopens_without_bridging_the_old_interval() {
        let feed = feed();
        let mut p = begin(&feed);
        pair(&mut p, 0, true);
        pair(&mut p, 1000, true);
        pair(&mut p, 1200, true);
        let view = feed.view().unwrap();
        assert_eq!(view.generation(), 2);
        let rows = view.snapshot().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].row.pts, Duration::from_millis(1000));
    }
    #[test]
    fn bounds() {
        let f = feed();
        let mut p = begin(&f);
        let mut huge = vec![0; MAX_HEADER + 1];
        huge[0] = 0x17;
        p.packet(true, 0, &huge).unwrap();
        assert_eq!(f.view().unwrap().last_break(), Some(Limit));
        drop(p);
        let mut p = begin(&f);
        let audio = sample(&[0xaf, 1]);
        for i in 0..MAX_PACKETS {
            p.packet(false, i as u32, audio).unwrap();
        }
        assert_eq!(p.pending.packets.len(), MAX_PACKETS);
        p.packet(false, 256, audio).unwrap();
        assert!(p.pending.packets.is_empty());
        assert_eq!(f.view().unwrap().last_break(), Some(Limit));
        // Stress the byte budget with a length-delimited filler NAL, not invalid AAC.
        let padded = |frame_type, len: usize| {
            let mut packet = sample(&[frame_type, 1]).to_vec();
            packet.extend_from_slice(&((len - packet.len() - 4) as u32).to_be_bytes());
            packet.push(12);
            packet.resize(len - 1, 0xff);
            packet.push(0x80);
            packet
        };
        let huge = padded(0x17, MAX_PENDING);
        p.packet(true, 0, &huge).unwrap();
        assert_eq!(p.pending.bytes, MAX_PENDING);
        p.packet(true, 0, sample(&[0x17, 1])).unwrap();
        assert_eq!(p.pending.bytes, 0);
        assert_eq!(f.view().unwrap().last_break(), Some(Limit));
        pair(&mut p, 0, true);
        for i in 1..=8 {
            pair(&mut p, i * 250, false);
        }
        p.packet(true, 2001, sample(&[0x17, 1])).unwrap();
        assert_eq!(f.view().unwrap().last_break(), Some(Gap));
        drop(p);
        for (span, n, expected) in [(100, 91, 90), (1000, 61, 60)] {
            let mut p = begin(&f);
            for t in (0..=n * span).step_by(100) {
                pair(&mut p, t, t % span == 0);
            }
            assert_eq!(f.view().unwrap().snapshot().unwrap().len(), expected);
        }
        let mut p = begin(&f);
        let huge = padded(0x27, MAX_PENDING - 8192);
        for i in 0..=34 {
            pair(&mut p, i * 200, true);
            p.packet(true, i * 200 + 10, &huge).unwrap();
        }
        let view = f.view().unwrap();
        let rows = view.snapshot().unwrap();
        assert_eq!(rows.len(), 32);
        assert_eq!(view.bytes(), rows.iter().map(|r| r.size).sum::<usize>());
        assert!(view.bytes() <= MAX_BYTES);
        let bytes = view.bytes();
        drop(view);
        let depth = rows.last().unwrap().row.pts - rows.first().unwrap().row.pts;
        eprintln!(
            "DVR byte cap: {} rows, {} ms probe depth, {bytes} encoded bytes",
            rows.len(),
            depth.as_millis()
        );
    }
}
