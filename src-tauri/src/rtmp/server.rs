//! RTMP Server Implementation
//!
//! Uses rml_rtmp for protocol handling, tokio for networking.
//! Receives video/audio data from OBS and feeds it into the ring buffer.

use super::{dvr::DvrPublisher, DvrFeed};
use crate::buffer::{GopBuffer, PushedGop, SequencedGop};
use crate::video::{Gop, GopBuilder};
use crate::StreamStats;
use bytes::Bytes;
use rml_rtmp::handshake::{Handshake, HandshakeProcessResult, PeerType};
use rml_rtmp::sessions::{
    ServerSession, ServerSessionConfig, ServerSessionEvent, ServerSessionResult,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::{broadcast, watch, Mutex};
use tracing::{debug, error, info, warn};

#[derive(Debug, Error)]
pub enum RtmpError {
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    #[error("Handshake failed: {0}")]
    Handshake(String),

    #[error("Session error: {0}")]
    Session(String),

    #[error("Server not running")]
    NotRunning,
}

#[derive(Debug, Clone)]
pub enum RtmpEvent {
    ClientConnected {
        app_name: String,
    },
    ClientDisconnected,
    StreamStarted {
        stream_key: String,
    },
    /// Stream ended. last_pts_ms is the most recent video frame timestamp seen,
    /// used by the session handler to close (end_current_take) any active take.
    StreamStopped {
        last_pts_ms: u64,
    },
    /// A complete GOP was pushed to the buffer. Identity and evidence are captured at the ring
    /// insertion site; consumers must not derive them from telemetry or current headers.
    GopPushed {
        seq: u64,
        generation: u64,
        epoch_id: u32,
        /// Persistent source identity stamped at the ring insertion site.
        source_id: crate::buffer::SourceId,
        pts_ms: u64,
        /// Pause epoch on the first complete group built after a pause/resume transition.
        after_pause_epoch: Option<u64>,
        gop: QueuedGop,
    },
    /// Every complete group built before Pause `epoch` is already ahead of this in the queue.
    PauseReached {
        epoch: u64,
        ticket: u64,
    },
    /// Resume arrived while pre-pause groups were still draining in the queue.
    ResumeReached {
        new_segment: bool,
        press_ms: Option<u64>,
        ticket: u64,
        recording_run: u64,
    },
    /// The recording is so far behind that a group no longer fits into the queue. It is lost.
    GroupLost,
}

/// Footage that may wait for a slow disk. It is shared with the buffer, but the buffer lets go of
/// it earlier, so without a limit high bitrates and long keyframe intervals could fill the memory.
const MAX_QUEUED_BYTES: usize = 256 * 1024 * 1024;
/// Maximum queued GOP events; control events (`PauseReached`, `ResumeReached`, `StreamStopped`,
/// `GroupLost`) have dedicated extra capacity so they never push out the oldest queued GOP.
const MAX_QUEUED_GROUPS: usize = 100;
const CONTROL_EVENT_SLOTS: usize = 256;

/// A group on its way to the recording, shared with the buffer.
#[derive(Debug, Clone)]
pub struct QueuedGop {
    item: Arc<SequencedGop>,
    _waiting: Arc<QueuedBytes>,
}

impl std::ops::Deref for QueuedGop {
    type Target = Gop;

    fn deref(&self) -> &Gop {
        &self.item.gop
    }
}

/// Counts as waiting until nobody holds the group's event any more.
#[derive(Debug)]
struct QueuedBytes {
    total: Arc<AtomicUsize>,
    groups: Arc<AtomicUsize>,
    bytes: usize,
}

impl Drop for QueuedBytes {
    fn drop(&mut self) {
        self.total.fetch_sub(self.bytes, Ordering::SeqCst);
        self.groups.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Debug, Clone)]
struct EventQueue {
    events: broadcast::Sender<RtmpEvent>,
    waiting: Arc<AtomicUsize>,
    waiting_groups: Arc<AtomicUsize>,
    max_groups: usize,
    max_bytes: usize,
}

impl EventQueue {
    fn new() -> Self {
        Self::with_limits(MAX_QUEUED_GROUPS, MAX_QUEUED_BYTES)
    }

    fn with_limits(max_groups: usize, max_bytes: usize) -> Self {
        Self {
            // Room for `max_groups` GOPs plus dedicated slots for control events so PauseReached,
            // ResumeReached, StreamStopped, and GroupLost never evict a queued GOP.
            events: broadcast::channel(max_groups + CONTROL_EVENT_SLOTS).0,
            waiting: Arc::default(),
            waiting_groups: Arc::default(),
            max_groups,
            max_bytes,
        }
    }

    fn send(&self, event: RtmpEvent) -> usize {
        self.events.send(event).unwrap_or(0)
    }

    /// One group always fits (even if larger than `max_bytes`), up to `max_groups`.
    fn send_group(
        &self,
        pushed: PushedGop,
        item: Arc<SequencedGop>,
        after_pause_epoch: Option<u64>,
    ) {
        let bytes = item.gop.total_size();
        let before_bytes = self.waiting.fetch_add(bytes, Ordering::SeqCst);
        let before_groups = self.waiting_groups.fetch_add(1, Ordering::SeqCst);
        let waiting = Arc::new(QueuedBytes {
            total: self.waiting.clone(),
            groups: self.waiting_groups.clone(),
            bytes,
        });
        if before_groups >= self.max_groups
            || (before_bytes > 0 && before_bytes + bytes > self.max_bytes)
        {
            drop(waiting);
            tracing::error!(
                name: "rf.queue_full",
                waiting_bytes = before_bytes,
                waiting_groups = before_groups,
                group = pushed.seq,
                "The recording is too far behind"
            );
            let _ = self.send(RtmpEvent::GroupLost);
            return;
        }
        let _ = self.send(RtmpEvent::GopPushed {
            seq: pushed.seq,
            generation: pushed.generation,
            epoch_id: pushed.epoch_id,
            source_id: pushed.source_id,
            pts_ms: item.gop.pts.as_millis() as u64,
            after_pause_epoch,
            gop: QueuedGop {
                item,
                _waiting: waiting,
            },
        });
    }
}

pub struct RtmpServer<B: GopBuffer + Send + Sync + 'static> {
    port: u16,
    buffer: Arc<B>,
    stats: Arc<StreamStats>,
    is_paused: Arc<std::sync::atomic::AtomicBool>,
    event_tx: EventQueue,
    running: Arc<std::sync::atomic::AtomicBool>,
    /// Serializes ring insertion and event publication across concurrent RTMP clients. Clear-buffer
    /// takes the same gate before advancing the generation.
    ingest_transaction: Arc<Mutex<()>>,
    /// Serializes queued GOP application against clear-buffer without blocking ring insertion.
    event_apply_transaction: Arc<Mutex<()>>,
    /// RetakeForge has one global ring/codec timeline, so only one publisher may own it at a time.
    active_publisher: Arc<AtomicBool>,
    dvr: Option<Arc<DvrFeed>>,
    /// True while a camera owns the feed. OBS has to wait then.
    camera_turn: watch::Sender<bool>,
    /// Connections from OBS that wait for the camera.
    waiting: Arc<AtomicUsize>,
}

/// While this exists, a camera owns the feed and OBS cannot send into it.
pub struct CameraTurn(watch::Sender<bool>);
impl Drop for CameraTurn {
    fn drop(&mut self) {
        self.0.send_replace(false);
    }
}

/// How long OBS is kept waiting for a camera that is about to stop, before it is turned away.
const TURN_WAIT: Duration = Duration::from_secs(3);

/// How long one that waited goes on asking. Another one that waited may have left without a word.
const LEASE_WAIT: Duration = Duration::from_secs(1);

/// What one connection knows about the camera.
struct Turn {
    camera: watch::Receiver<bool>,
    waiting: Arc<AtomicUsize>,
}

struct Waiting<'a>(&'a AtomicUsize);
impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Turn {
    async fn camera_starts(&mut self) {
        if self.camera.wait_for(|camera| *camera).await.is_err() {
            std::future::pending::<()>().await;
        }
    }

    /// OBS gives up at its first refusal, so it waits for a camera that is about to stop. It holds no lease
    /// meanwhile, or one that has already left would keep out the next one.
    async fn acquire(&mut self, lease: &mut PublisherLease) -> Result<bool, RtmpError> {
        if !*self.camera.borrow() {
            return Ok(lease.try_acquire());
        }
        self.waiting.fetch_add(1, Ordering::SeqCst);
        let _waiting = Waiting(&self.waiting);
        if tokio::time::timeout(TURN_WAIT, self.camera.wait_for(|camera| !*camera))
            .await
            .is_err()
        {
            tracing::warn!(name: "rf.obs_refused", code="camera_busy");
            return Err(RtmpError::Session("a camera is in use".into()));
        }
        let until = tokio::time::Instant::now() + LEASE_WAIT;
        while !lease.try_acquire() {
            if tokio::time::Instant::now() >= until {
                return Ok(false);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(true)
    }
}

impl<B: GopBuffer + Send + Sync + 'static> RtmpServer<B> {
    pub fn new(
        port: u16,
        buffer: Arc<B>,
        stats: Arc<StreamStats>,
        is_paused: Arc<std::sync::atomic::AtomicBool>,
    ) -> Self {
        Self {
            port,
            buffer,
            stats,
            is_paused,
            event_tx: EventQueue::new(),
            running: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            ingest_transaction: Arc::new(Mutex::new(())),
            event_apply_transaction: Arc::new(Mutex::new(())),
            active_publisher: Arc::new(AtomicBool::new(false)),
            dvr: None,
            camera_turn: watch::Sender::new(false),
            waiting: Arc::default(),
        }
    }

    pub fn with_dvr(mut self, feed: Arc<DvrFeed>) -> Self {
        self.dvr = Some(feed);
        self
    }

    /// Ends a connection from OBS that is open now, and keeps new ones waiting until this is dropped.
    pub fn camera_turn(&self) -> CameraTurn {
        self.camera_turn.send_replace(true);
        CameraTurn(self.camera_turn.clone())
    }

    fn turn(&self) -> Turn {
        Turn {
            camera: self.camera_turn.subscribe(),
            waiting: self.waiting.clone(),
        }
    }

    /// OBS sends video, or waits for a camera to stop.
    pub fn obs_is_here(&self) -> bool {
        self.active_publisher.load(Ordering::SeqCst) || self.waiting.load(Ordering::SeqCst) > 0
    }

    /// Another program uses the port, so OBS cannot reach this one.
    pub fn port_busy(&self) -> bool {
        self.stats.rtmp_bind_failed.load(Ordering::SeqCst)
    }

    pub async fn lock_ingest_transaction(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.ingest_transaction).lock_owned().await
    }

    pub async fn lock_event_apply_transaction(&self) -> tokio::sync::OwnedMutexGuard<()> {
        Arc::clone(&self.event_apply_transaction).lock_owned().await
    }

    /// Run `begin` under `ingest_transaction` (pure RAM, microseconds) and enqueue a
    /// `PauseReached` barrier strictly behind every complete group built before Pause.
    /// Returns the number of live receivers that received the barrier (`0` if none).
    pub async fn pause_and_fence<F>(&self, begin: F) -> Result<usize, String>
    where
        F: FnOnce() -> Result<Option<(u64, u64)>, String>,
    {
        let _ingest = self.ingest_transaction.lock().await;
        match begin()? {
            Some((epoch, ticket)) => Ok(self
                .event_tx
                .send(RtmpEvent::PauseReached { epoch, ticket })),
            None => Ok(0),
        }
    }

    /// Run `begin` under `ingest_transaction` (pure RAM, microseconds). If `begin` asks to defer
    /// creating a new Segment until queued pre-pause groups drain, enqueue `ResumeReached` strictly
    /// behind `PauseReached` and ahead of any post-resume group.
    pub async fn resume_and_fence<F>(
        &self,
        new_segment: bool,
        press_ms: Option<u64>,
        recording_run: u64,
        begin: F,
    ) -> Result<usize, String>
    where
        F: FnOnce() -> Result<Option<u64>, String>,
    {
        let _ingest = self.ingest_transaction.lock().await;
        match begin()? {
            Some(ticket) => Ok(self.event_tx.send(RtmpEvent::ResumeReached {
                new_segment,
                press_ms,
                ticket,
                recording_run,
            })),
            None => Ok(0),
        }
    }

    pub fn subscribe(&self) -> broadcast::Receiver<RtmpEvent> {
        self.event_tx.events.subscribe()
    }

    pub fn is_running(&self) -> bool {
        self.running.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub async fn start(&self) -> Result<(), RtmpError> {
        // Bind the RTMP listener, falling back through consecutive ports if the configured
        // port is busy (for example, a stale or stuck socket on 1935), and report the actual
        // bound port in `stats.rtmp_port` so the UI shows where to point OBS. On Unix,
        // SO_REUSEADDR only skips the wait after an old connection. On Windows it would share a
        // port that another program uses, and nobody would notice.
        const PORT_TRIES: u16 = 6;
        let mut bound: Option<(TcpListener, u16)> = None;
        let mut last_err: Option<std::io::Error> = None;
        for offset in 0..if self.dvr.is_some() { 1 } else { PORT_TRIES } {
            let port = self.port.saturating_add(offset);
            let addr = format!("127.0.0.1:{}", port);
            let sockaddr: std::net::SocketAddr = match addr.parse() {
                Ok(a) => a,
                Err(e) => {
                    last_err = Some(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        format!("invalid RTMP bind addr {addr}: {e}"),
                    ));
                    continue;
                }
            };
            let socket = match TcpSocket::new_v4() {
                Ok(s) => s,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };
            #[cfg(unix)]
            let _ = socket.set_reuseaddr(true);
            if let Err(e) = socket.bind(sockaddr) {
                if self.dvr.is_some() && !self.stats.rtmp_bind_failed.load(Ordering::SeqCst) {
                    tracing::warn!(name: "rf.obs_bind", port, code=?e.kind());
                }
                tracing::warn!("RTMP port {} busy ({}); trying next port", port, e);
                last_err = Some(e);
                continue;
            }
            match socket.listen(1024) {
                Ok(l) => {
                    bound = Some((l, port));
                    break;
                }
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            }
        }
        let (listener, bound_port) = match bound {
            Some(b) => b,
            None => {
                return Err(last_err
                    .unwrap_or_else(|| {
                        std::io::Error::new(std::io::ErrorKind::AddrInUse, "no free RTMP port")
                    })
                    .into());
            }
        };

        if self.dvr.is_some() {
            tracing::info!(name: "rf.obs_listen", port=bound_port);
        }
        if bound_port == self.port {
            info!("RTMP server listening on 127.0.0.1:{}", bound_port);
        } else {
            tracing::warn!(
                "RTMP server listening on 127.0.0.1:{} — configured port {} was busy. Point OBS to rtmp://localhost:{}/live",
                bound_port,
                self.port,
                bound_port
            );
        }
        // Record the actual bound port + clear any prior bind-failure flag (the UI reads both).
        self.stats
            .rtmp_port
            .store(bound_port, std::sync::atomic::Ordering::SeqCst);
        self.stats
            .rtmp_bind_failed
            .store(false, std::sync::atomic::Ordering::SeqCst);
        self.running
            .store(true, std::sync::atomic::Ordering::SeqCst);

        while self.running.load(std::sync::atomic::Ordering::SeqCst) {
            match listener.accept().await {
                Ok((stream, addr)) => {
                    if self.dvr.is_some() {
                        tracing::info!(name: "rf.obs_connect", port=bound_port);
                    }
                    info!("New RTMP connection from {}", addr);
                    let buffer = Arc::clone(&self.buffer);
                    let event_tx = self.event_tx.clone();
                    let stats = Arc::clone(&self.stats);
                    let is_paused = Arc::clone(&self.is_paused);
                    let ingest_transaction = Arc::clone(&self.ingest_transaction);
                    let active_publisher = Arc::clone(&self.active_publisher);
                    let dvr = self.dvr.clone();
                    let turn = self.turn();
                    tokio::spawn(async move {
                        let replay = dvr.is_some();
                        let result = handle_client(
                            stream,
                            buffer,
                            stats,
                            is_paused,
                            event_tx,
                            ingest_transaction,
                            active_publisher,
                            dvr,
                            turn,
                        )
                        .await;
                        if replay {
                            tracing::info!(name: "rf.obs_end", failed=result.is_err());
                        }
                        if let Err(e) = result {
                            error!("Client handler error: {}", e);
                        }
                    });
                }
                Err(e) => {
                    error!("Accept error: {}", e);
                }
            }
        }

        Ok(())
    }

    pub fn stop(&self) {
        self.running
            .store(false, std::sync::atomic::Ordering::SeqCst);
        info!("RTMP server stopping");
    }
}

fn mirror_gops_completed(stats: &StreamStats, seq: u64) {
    stats
        .gops_completed
        .fetch_max(seq.saturating_add(1), Ordering::SeqCst);
}

pub fn gop_generation_is_current(event_generation: u64, current_generation: u64) -> bool {
    event_generation == current_generation
}

struct PublisherLease {
    active: Arc<AtomicBool>,
    held: bool,
    feed: Option<Arc<DvrFeed>>,
    publisher: Option<DvrPublisher>,
}

impl PublisherLease {
    fn new(active: Arc<AtomicBool>) -> Self {
        Self {
            active,
            held: false,
            feed: None,
            publisher: None,
        }
    }

    fn try_acquire(&mut self) -> bool {
        if self.held {
            return false;
        }
        if self
            .active
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            self.held = true;
            true
        } else {
            false
        }
    }

    fn is_held(&self) -> bool {
        self.held
    }

    fn release(&mut self) {
        if self.held {
            // Revoke even on task cancellation, before another connection can win.
            drop(self.publisher.take());
            self.active.store(false, Ordering::SeqCst);
            self.held = false;
        }
    }
}

impl Drop for PublisherLease {
    fn drop(&mut self) {
        self.release();
    }
}

#[derive(Debug)]
struct CompletedClientGop {
    gop: Gop,
    builder_generation: u64,
    after_pause_epoch: Option<u64>,
}

#[derive(Debug)]
struct GenerationTrackedGopBuilder {
    builder: GopBuilder,
    partial_generation: Option<u64>,
    /// A codec header that arrived while a GOP was open. That GOP still needs the old one.
    next_avc_header: Option<Vec<u8>>,
    next_aac_header: Option<Vec<u8>>,
    /// `StreamStats::pauses` when the last packet arrived.
    pauses: u64,
    /// Pause epoch once the builder was reset after a pause, until the next completed GOP consumes it.
    after_pause_epoch: Option<u64>,
}

impl GenerationTrackedGopBuilder {
    fn new() -> Self {
        Self::new_with_pauses(0)
    }

    fn new_with_pauses(pauses: u64) -> Self {
        Self {
            builder: GopBuilder::new(),
            partial_generation: None,
            next_avc_header: None,
            next_aac_header: None,
            pauses,
            after_pause_epoch: None,
        }
    }

    fn mark_after_pause(&mut self) {
        self.after_pause_epoch = Some(self.pauses.max(1));
    }

    fn is_empty(&self) -> bool {
        self.builder.is_empty()
    }

    /// Was the recording paused since the last packet? The pause may be over already.
    fn crossed_pause(&mut self, pauses: u64) -> bool {
        std::mem::replace(&mut self.pauses, pauses) != pauses
    }

    /// The same for a sound header. `known` tells whether there is one already: the first one
    /// belongs to the open GOP as well.
    fn aac_header_due(&mut self, data: &Bytes, paused: bool, known: bool) -> Option<Vec<u8>> {
        let header = aac_sequence_header(data)?;
        if known && (paused || self.builder.is_open()) {
            self.next_aac_header = Some(header);
            return None;
        }
        self.next_aac_header = None;
        Some(header)
    }

    /// The sound header that waited for this keyframe.
    fn waiting_aac_header(&mut self, data: &Bytes, paused: bool) -> Option<Vec<u8>> {
        (is_keyframe_packet(data) && !paused)
            .then(|| self.next_aac_header.take())
            .flatten()
    }

    /// The codec header to register after this packet, and after the GOP it completed was
    /// published. A header in the middle of a GOP waits for the keyframe it describes.
    fn avc_header_due(&mut self, data: &Bytes, paused: bool) -> Option<Vec<u8>> {
        if let Some(header) = avc_sequence_header(data) {
            if paused || self.builder.is_open() {
                self.next_avc_header = Some(header);
                return None;
            }
            self.next_avc_header = None;
            return Some(header);
        }
        (is_keyframe_packet(data) && !paused)
            .then(|| self.next_avc_header.take())
            .flatten()
    }

    fn push_video_data(
        &mut self,
        data: &Bytes,
        timestamp: Duration,
        generation_sample: u64,
    ) -> Option<CompletedClientGop> {
        let was_empty = self.builder.is_empty();
        let completed_generation = self.partial_generation;
        let completed = self.builder.push_video_data(data, timestamp);

        if completed.is_some() {
            // A keyframe completed the old partial GOP and became the first frame of the next one.
            self.partial_generation = (!self.builder.is_empty()).then_some(generation_sample);
        } else if was_empty && !self.builder.is_empty() {
            // Sample before feeding the first retained frame. A concurrent clear can only make this
            // generation stale, never stamp a pre-clear frame with the new generation.
            self.partial_generation = Some(generation_sample);
        }

        completed.map(|gop| CompletedClientGop {
            gop,
            builder_generation: completed_generation
                .expect("a completed GOP always had a sampled partial generation"),
            after_pause_epoch: self.after_pause_epoch.take(),
        })
    }

    fn push_audio_data(&mut self, data: &Bytes, timestamp: Duration) {
        self.builder.push_audio_data(data, timestamp);
    }

    fn reset(&mut self) {
        self.builder.reset();
        self.partial_generation = None;
    }

    fn flush(&mut self) -> Option<CompletedClientGop> {
        let generation = self.partial_generation?;
        let gop = self.builder.flush()?;
        self.partial_generation = None;
        Some(CompletedClientGop {
            gop,
            builder_generation: generation,
            after_pause_epoch: self.after_pause_epoch.take(),
        })
    }
}

fn is_keyframe_packet(data: &Bytes) -> bool {
    data.len() >= 2 && data[0] == 0x17 && data[1] == 0x01
}

fn avc_sequence_header(data: &Bytes) -> Option<Vec<u8>> {
    (data.len() >= 2 && data[0] == 0x17 && data[1] == 0x00).then(|| data.to_vec())
}

fn aac_sequence_header(data: &Bytes) -> Option<Vec<u8>> {
    (data.len() >= 2 && (data[0] & 0xF0) == 0xA0 && data[1] == 0x00).then(|| data.to_vec())
}

/// Called only while the server-wide ingest transaction is held.
fn push_completed_if_current<B: GopBuffer + Send + Sync>(
    buffer: &B,
    completed: CompletedClientGop,
) -> Option<(PushedGop, Arc<SequencedGop>)> {
    let current_generation = buffer.ingest_generation();
    if !gop_generation_is_current(completed.builder_generation, current_generation) {
        warn!(
            "Discarding completed GOP from builder generation {} after ring advanced to {}",
            completed.builder_generation, current_generation
        );
        return None;
    }
    let (pushed, item) = buffer.push_shared(completed.gop);
    debug_assert_eq!(pushed.generation, current_generation);
    Some((pushed, item))
}

/// Caller must hold `ingest_transaction`.
fn publish_completed_gop_locked<B: GopBuffer + Send + Sync>(
    completed: CompletedClientGop,
    buffer: &Arc<B>,
    stats: &Arc<StreamStats>,
    event_tx: &EventQueue,
) {
    let gop_pts_ms = completed.gop.pts.as_millis() as u64;
    let gop_duration_us = completed.gop.duration.as_micros() as u64;
    let after_pause_epoch = completed.after_pause_epoch;
    let push_start = std::time::Instant::now();
    let Some((pushed, item)) = push_completed_if_current(buffer.as_ref(), completed) else {
        return;
    };
    let push_us = push_start.elapsed().as_micros() as u64;
    mirror_gops_completed(stats, pushed.seq);

    let now_us = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64;
    stats
        .last_gop_assembly_us
        .store(gop_duration_us, Ordering::SeqCst);
    stats.last_buffer_push_us.store(push_us, Ordering::SeqCst);
    stats
        .last_gop_arrival_epoch_us
        .store(now_us, Ordering::SeqCst);
    stats.latest_gop_pts_ms.store(gop_pts_ms, Ordering::SeqCst);

    if pushed.seq % 10 == 0 {
        debug!(
            "Pipeline timing | gop_assembly={}us buffer_push={}us total_gops={}",
            gop_duration_us,
            push_us,
            pushed.seq.saturating_add(1)
        );
    }

    event_tx.send_group(pushed, item, after_pause_epoch);
}

async fn publish_completed_gop<B: GopBuffer + Send + Sync>(
    completed: CompletedClientGop,
    buffer: &Arc<B>,
    stats: &Arc<StreamStats>,
    event_tx: &EventQueue,
    ingest_transaction: &Arc<Mutex<()>>,
) {
    let _ingest = ingest_transaction.lock().await;
    publish_completed_gop_locked(completed, buffer, stats, event_tx);
}

/// Wall-clock microseconds since the epoch, matching the existing inline computation in
/// `publish_completed_gop` and `get_stream_stats` (same clock, same fallback on a clock error).
fn epoch_now_us() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_micros() as u64
}

/// Record that a lease-held video message was accepted.
///
/// Ordering is load-bearing: the freshness stamp is written BEFORE the live flag, so an observer
/// that sees `is_streaming == true` can never read a stale stamp left over from a previous
/// session. `StreamStats::ingest_is_live` reads them in the opposite order (flag first), which
/// makes the pair safe in both directions without a lock.
///
/// Called from the `VideoDataReceived` arm only: after the publisher-lease check (a rejected or
/// lease-less client never reaches here) and before the pause branch (so pausing assignment does
/// not make a live stream read dead).
fn mark_video_arrival(stats: &StreamStats, now_us: u64) {
    stats
        .last_video_arrival_epoch_us
        .store(now_us, Ordering::SeqCst);
    stats.is_streaming.store(true, Ordering::SeqCst);
}

async fn finish_publisher<B: GopBuffer + Send + Sync>(
    lease: &mut PublisherLease,
    gop_builder: &Arc<Mutex<GenerationTrackedGopBuilder>>,
    buffer: &Arc<B>,
    stats: &Arc<StreamStats>,
    is_paused: &Arc<std::sync::atomic::AtomicBool>,
    event_tx: &EventQueue,
    ingest_transaction: &Arc<Mutex<()>>,
) {
    if !lease.is_held() {
        return;
    }
    if lease.feed.is_some() {
        lease.release();
        return;
    }
    stats.is_streaming.store(false, Ordering::SeqCst);
    {
        let _ingest = ingest_transaction.lock().await;
        let paused = is_paused.load(Ordering::SeqCst);
        let completed = {
            let mut builder = gop_builder.lock().await;
            let crossed = builder.crossed_pause(stats.pauses.load(Ordering::SeqCst));
            if paused || crossed {
                builder.reset();
                None
            } else {
                builder.flush()
            }
        };
        if let Some(completed) = completed {
            publish_completed_gop_locked(completed, buffer, stats, event_tx);
        }
        let last_pts_ms = stats.last_timestamp_ms.load(Ordering::SeqCst);
        event_tx.send(RtmpEvent::StreamStopped { last_pts_ms });
    }
    lease.release();
}

async fn handle_client<B: GopBuffer + Send + Sync>(
    mut stream: TcpStream,
    buffer: Arc<B>,
    stats: Arc<StreamStats>,
    is_paused: Arc<std::sync::atomic::AtomicBool>,
    event_tx: EventQueue,
    ingest_transaction: Arc<Mutex<()>>,
    active_publisher: Arc<AtomicBool>,
    dvr: Option<Arc<DvrFeed>>,
    mut turn: Turn,
) -> Result<(), RtmpError> {
    // Perform RTMP handshake
    let mut handshake = Handshake::new(PeerType::Server);
    let mut handshake_complete = false;
    let mut handshake_started = false;
    let mut read_buf = vec![0u8; 4096];
    let mut leftover_bytes: Vec<u8> = Vec::new();

    while !handshake_complete {
        let bytes_read = stream.read(&mut read_buf).await?;
        if bytes_read == 0 {
            if !handshake_started {
                debug!("RTMP connection closed before handshake");
                return Ok(());
            }
            return Err(RtmpError::Handshake(
                "Connection closed during handshake".into(),
            ));
        }
        handshake_started = true;

        let result = handshake
            .process_bytes(&read_buf[..bytes_read])
            .map_err(|e| RtmpError::Handshake(format!("{:?}", e)))?;

        match result {
            HandshakeProcessResult::InProgress { response_bytes } => {
                stream.write_all(&response_bytes).await?;
            }
            HandshakeProcessResult::Completed {
                response_bytes,
                remaining_bytes,
            } => {
                stream.write_all(&response_bytes).await?;
                handshake_complete = true;
                leftover_bytes = remaining_bytes;
                debug!(
                    "RTMP handshake complete, {} remaining bytes",
                    leftover_bytes.len()
                );
            }
        }
    }

    info!("RTMP handshake completed successfully");

    // Create RTMP session
    let config = ServerSessionConfig::new();
    let (mut session, initial_results) =
        ServerSession::new(config).map_err(|e| RtmpError::Session(format!("{:?}", e)))?;

    // Send initial results
    for result in initial_results {
        handle_session_result(&mut stream, result).await?;
    }

    // GOP builder for assembling video frames, paired with the generation sampled at its first frame.
    let gop_builder = Arc::new(Mutex::new(GenerationTrackedGopBuilder::new_with_pauses(
        stats.pauses.load(Ordering::SeqCst),
    )));
    let mut publisher_lease = PublisherLease::new(active_publisher);
    publisher_lease.feed = dvr;
    let mut session_buf = vec![0u8; 65536];
    // Track pause state transitions to reset builder after resume
    let mut was_paused = false;

    // Once a client can own the publisher lease, every error path must flush/release it too. `?`
    // returns from this inner block so terminal cleanup runs below for EOF, protocol errors, and I/O
    // errors alike.
    let client_result: Result<(), RtmpError> = async {
        // Process any leftover bytes from handshake FIRST
        if !leftover_bytes.is_empty() {
            debug!(
                "Processing {} leftover bytes from handshake",
                leftover_bytes.len()
            );
            let results = session
                .handle_input(&leftover_bytes)
                .map_err(|e| RtmpError::Session(format!("{:?}", e)))?;

            for result in results {
                match &result {
                    ServerSessionResult::OutboundResponse(packet) => {
                        debug!("Sending outbound response: {} bytes", packet.bytes.len());
                        handle_session_result(&mut stream, result).await?;
                    }
                    ServerSessionResult::RaisedEvent(event) => {
                        debug!("Raised event: {:?}", std::mem::discriminant(event));
                        handle_session_event(
                            event,
                            &mut stream,
                            &mut session,
                            &buffer,
                            &gop_builder,
                            &stats,
                            &is_paused,
                            &mut was_paused,
                            &event_tx,
                            &ingest_transaction,
                            &mut publisher_lease,
                            &mut turn,
                        )
                        .await?;
                    }
                    ServerSessionResult::UnhandleableMessageReceived(msg) => {
                        if matches!(msg.type_id, 8 | 9) {
                            if let Some(publisher) = publisher_lease.publisher.as_mut() {
                                publisher
                                    .packet_lost()
                                    .map_err(|_| RtmpError::Session("DVR unavailable".into()))?;
                            }
                        }
                        debug!("Unhandleable message type: {}", msg.type_id);
                    }
                }
            }
        }

        loop {
            let bytes_read = tokio::select! {
                _ = turn.camera_starts(), if publisher_lease.is_held() => {
                    tracing::info!(name: "rf.obs_stop", reason="camera_started");
                    info!("A camera starts, so the video from OBS ends");
                    break;
                }
                read = stream.read(&mut session_buf) => read?,
            };
            if bytes_read == 0 {
                info!("Client disconnected");
                finish_publisher(
                    &mut publisher_lease,
                    &gop_builder,
                    &buffer,
                    &stats,
                    &is_paused,
                    &event_tx,
                    &ingest_transaction,
                )
                .await;
                if publisher_lease.feed.is_none() {
                    event_tx.send(RtmpEvent::ClientDisconnected);
                }
                break;
            }

            // Pass raw bytes to session - it handles chunk parsing internally
            let results = session
                .handle_input(&session_buf[..bytes_read])
                .map_err(|e| RtmpError::Session(format!("{:?}", e)))?;

            debug!("Processing {} results from session", results.len());
            for result in results {
                match &result {
                    ServerSessionResult::OutboundResponse(packet) => {
                        debug!("Sending outbound response: {} bytes", packet.bytes.len());
                        handle_session_result(&mut stream, result).await?;
                    }
                    ServerSessionResult::RaisedEvent(event) => {
                        debug!("Raised event: {:?}", std::mem::discriminant(event));
                        handle_session_event(
                            event,
                            &mut stream,
                            &mut session,
                            &buffer,
                            &gop_builder,
                            &stats,
                            &is_paused,
                            &mut was_paused,
                            &event_tx,
                            &ingest_transaction,
                            &mut publisher_lease,
                            &mut turn,
                        )
                        .await?;
                    }
                    ServerSessionResult::UnhandleableMessageReceived(msg) => {
                        if matches!(msg.type_id, 8 | 9) {
                            if let Some(publisher) = publisher_lease.publisher.as_mut() {
                                publisher
                                    .packet_lost()
                                    .map_err(|_| RtmpError::Session("DVR unavailable".into()))?;
                            }
                        }
                        debug!("Unhandleable message type: {}", msg.type_id);
                    }
                }
            }
        }

        Ok(())
    }
    .await;
    finish_publisher(
        &mut publisher_lease,
        &gop_builder,
        &buffer,
        &stats,
        &is_paused,
        &event_tx,
        &ingest_transaction,
    )
    .await;
    client_result
}

async fn handle_session_result(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    result: ServerSessionResult,
) -> Result<(), RtmpError> {
    if let ServerSessionResult::OutboundResponse(data) = result {
        stream.write_all(&data.bytes).await?;
    }
    Ok(())
}

// rml_rtmp dispatches type 8/9 messages as ordinary media events even when
// their FLV envelopes are truncated. A missing envelope is a lost packet, not
// an ignorable sample or a trustworthy codec change.
fn dispatch_dvr(
    publisher: &mut DvrPublisher,
    video: bool,
    ms: u32,
    data: &[u8],
) -> Result<(), RtmpError> {
    if data.len() < if video { 5 } else { 2 } {
        publisher.packet_lost()
    } else {
        publisher.packet(video, ms, data)
    }
    .map_err(|_| RtmpError::Session("DVR unavailable".into()))
}

// A publish key authorizes streaming. Never format the key or the whole RTMP event.
fn key_summary(key: &str) -> &'static str {
    match key.len() {
        0 => "key_given=false key_length=empty",
        1..=8 => "key_given=true key_length=short",
        9..=32 => "key_given=true key_length=medium",
        _ => "key_given=true key_length=long",
    }
}

async fn handle_session_event<B: GopBuffer + Send + Sync>(
    event: &ServerSessionEvent,
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    session: &mut ServerSession,
    buffer: &Arc<B>,
    gop_builder: &Arc<Mutex<GenerationTrackedGopBuilder>>,
    stats: &Arc<StreamStats>,
    is_paused: &Arc<std::sync::atomic::AtomicBool>,
    was_paused: &mut bool,
    event_tx: &EventQueue,
    ingest_transaction: &Arc<Mutex<()>>,
    publisher_lease: &mut PublisherLease,
    turn: &mut Turn,
) -> Result<(), RtmpError> {
    match event {
        ServerSessionEvent::ConnectionRequested {
            request_id,
            app_name,
        } => {
            info!("Connection requested for app: {}", app_name);
            let results = session
                .accept_request(*request_id)
                .map_err(|e| RtmpError::Session(format!("{:?}", e)))?;

            for result in results {
                handle_session_result(stream, result).await?;
            }

            if publisher_lease.feed.is_some() {
                return Ok(());
            }
            event_tx.send(RtmpEvent::ClientConnected {
                app_name: app_name.clone(),
            });
        }

        ServerSessionEvent::PublishStreamRequested {
            request_id,
            app_name,
            stream_key,
            mode: _,
        } => {
            info!(
                "Publish requested: app={}, {}",
                app_name,
                key_summary(stream_key)
            );
            if !turn.acquire(publisher_lease).await? {
                if publisher_lease.feed.is_some() {
                    tracing::warn!(name: "rf.obs_refused", code="publisher_busy");
                }
                warn!(
                    "Rejecting RTMP publisher app={} {}: another publisher is active",
                    app_name,
                    key_summary(stream_key)
                );
                let results = session
                    .reject_request(
                        *request_id,
                        "NetStream.Publish.BadName",
                        "RetakeForge accepts one active publisher",
                    )
                    .map_err(|e| RtmpError::Session(format!("{:?}", e)))?;
                for result in results {
                    handle_session_result(stream, result).await?;
                }
                return Ok(());
            }

            let results = match session.accept_request(*request_id) {
                Ok(results) => results,
                Err(error) => {
                    publisher_lease.release();
                    return Err(RtmpError::Session(format!("{:?}", error)));
                }
            };
            if let Some(feed) = &publisher_lease.feed {
                tracing::info!(name: "rf.source", kind="obs");
                publisher_lease.publisher = Some(
                    feed.publish_with_audio(super::dvr::AudioOrigin::RealPaired)
                        .map_err(|_| RtmpError::Session("DVR unavailable".into()))?,
                );
            }
            for result in results {
                handle_session_result(stream, result).await?;
            }
            if publisher_lease.feed.is_some() {
                return Ok(());
            }
            stats.begin_stream();
            event_tx.send(RtmpEvent::StreamStarted {
                stream_key: stream_key.clone(),
            });
        }

        ServerSessionEvent::VideoDataReceived {
            app_name: _,
            stream_key: _,
            data,
            timestamp,
        } => {
            if !publisher_lease.is_held() {
                warn!("Ignoring video data from a client without the publisher lease");
                return Ok(());
            }
            if let Some(publisher) = publisher_lease.publisher.as_mut() {
                return dispatch_dvr(publisher, true, timestamp.value, data);
            }
            let timestamp_ms = timestamp.value;
            let data_len = data.len();

            debug!(
                "Video data received: {} bytes at {}ms",
                data_len, timestamp_ms
            );

            // Always update stats (so UI shows stream is alive even when paused)
            stats
                .bytes_received
                .fetch_add(data_len as u64, Ordering::SeqCst);
            stats.video_frames.fetch_add(1, Ordering::SeqCst);
            mark_video_arrival(stats, epoch_now_us());
            // A header in the middle of the stream can carry the time 0. The clock is that of the pictures.
            if avc_sequence_header(data).is_none() {
                stats
                    .last_timestamp_ms
                    .store(timestamp_ms as u64, Ordering::SeqCst);
                let _ = stats.first_timestamp_ms.compare_exchange(
                    u64::MAX,
                    timestamp_ms as u64,
                    Ordering::SeqCst,
                    Ordering::SeqCst,
                );
            }

            // Keyframes are the only packets that can complete and publish a GOP. Acquiring
            // `ingest_transaction` before checking `is_paused` linearizes GOP completion with
            // `pause_and_fence` / `resume_and_fence` so every pre-pause group precedes PauseReached
            // and no post-pause group can slip ahead of it.
            let _keyframe_ingest = if is_keyframe_packet(data) {
                Some(ingest_transaction.lock().await)
            } else {
                None
            };

            // Only feed data to GOP builder when NOT paused.
            let currently_paused = is_paused.load(Ordering::SeqCst);
            if gop_builder
                .lock()
                .await
                .crossed_pause(stats.pauses.load(Ordering::SeqCst))
            {
                *was_paused = true;
            }
            if currently_paused {
                *was_paused = true;
            } else {
                // If we just resumed from pause, discard partial builder data.
                // Partial GOPs (mid-keyframe-interval) cause decode artifacts at boundaries.
                if *was_paused {
                    let mut builder = gop_builder.lock().await;
                    let had_data = !builder.is_empty();
                    builder.reset();
                    builder.mark_after_pause();
                    *was_paused = false;
                    if had_data {
                        info!("Discarded partial pre-pause GOP (prevents boundary artifacts)");
                    }
                    info!("Builder reset after pause/resume transition");
                }

                // Sample before the packet can become the first frame of a partial GOP.
                let generation_sample = buffer.ingest_generation();
                let completed = gop_builder.lock().await.push_video_data(
                    data,
                    Duration::from_millis(timestamp_ms as u64),
                    generation_sample,
                );
                if let Some(completed) = completed {
                    let video_frames = completed
                        .gop
                        .frames
                        .iter()
                        .filter(|frame| frame.is_picture())
                        .count();
                    let audio_frames = completed
                        .gop
                        .frames
                        .iter()
                        .filter(|frame| !frame.is_video && frame.is_media())
                        .count();
                    info!(
                        "GOP complete: {} video + {} audio frames, {} bytes, {:?} duration",
                        video_frames,
                        audio_frames,
                        completed.gop.total_size(),
                        completed.gop.duration
                    );
                    if _keyframe_ingest.is_some() {
                        publish_completed_gop_locked(completed, buffer, stats, event_tx);
                    } else {
                        publish_completed_gop(
                            completed,
                            buffer,
                            stats,
                            event_tx,
                            ingest_transaction,
                        )
                        .await;
                    }
                }
            }
            drop(_keyframe_ingest);

            // Boundary ordering invariant: complete and publish the pre-packet GOP first. Only then
            // can this header alter the codec registry used by the next GOP.
            let (new_avc_header, new_aac_header) = {
                let mut builder = gop_builder.lock().await;
                (
                    builder.avc_header_due(data, currently_paused),
                    builder.waiting_aac_header(data, currently_paused),
                )
            };
            if let Some(header) = new_aac_header {
                info!("AAC sequence header registered ({} bytes)", header.len());
                buffer.set_aac_sequence_header(header);
            }
            if let Some(header) = new_avc_header {
                info!("AVC sequence header detected ({} bytes)", header.len());
                buffer.set_avc_sequence_header(header);
            }
        }

        ServerSessionEvent::AudioDataReceived {
            app_name: _,
            stream_key: _,
            data,
            timestamp,
        } => {
            if !publisher_lease.is_held() {
                warn!("Ignoring audio data from a client without the publisher lease");
                return Ok(());
            }
            if let Some(publisher) = publisher_lease.publisher.as_mut() {
                return dispatch_dvr(publisher, false, timestamp.value, data);
            }
            let timestamp_ms = timestamp.value;
            let data_len = data.len();

            debug!(
                "Audio data received: {} bytes at {}ms",
                data_len, timestamp_ms
            );

            // Always update stats.
            stats
                .bytes_received
                .fetch_add(data_len as u64, Ordering::SeqCst);
            stats.audio_frames.fetch_add(1, Ordering::SeqCst);
            // While the picture stands still, the sound shows how the time goes on.
            if aac_sequence_header(data).is_none() {
                stats
                    .last_timestamp_ms
                    .fetch_max(timestamp_ms as u64, Ordering::SeqCst);
            }

            // A pause can begin and end while no picture arrives. Sound after it must not join the
            // group from before it.
            let currently_paused = is_paused.load(Ordering::SeqCst);
            if gop_builder
                .lock()
                .await
                .crossed_pause(stats.pauses.load(Ordering::SeqCst))
                || currently_paused
            {
                *was_paused = true;
            }
            // Feed the packet before observing codec evidence, matching payload order.
            if !currently_paused && !*was_paused {
                gop_builder
                    .lock()
                    .await
                    .push_audio_data(data, Duration::from_millis(timestamp_ms as u64));
            }
            let known = buffer.get_aac_sequence_header().is_some();
            let new_aac_header =
                gop_builder
                    .lock()
                    .await
                    .aac_header_due(data, currently_paused, known);
            if let Some(header) = new_aac_header {
                info!("AAC sequence header detected ({} bytes)", header.len());
                buffer.set_aac_sequence_header(header);
            }
        }

        ServerSessionEvent::PublishStreamFinished {
            app_name,
            stream_key,
        } => {
            info!(
                "Stream finished: app={}, {}",
                app_name,
                key_summary(stream_key)
            );
            finish_publisher(
                publisher_lease,
                gop_builder,
                buffer,
                stats,
                is_paused,
                event_tx,
                ingest_transaction,
            )
            .await;
        }

        _ => {
            debug!(
                "Unhandled session event: {:?}",
                std::mem::discriminant(event)
            );
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_keys_are_only_reported_as_length_classes() {
        assert_eq!(key_summary(""), "key_given=false key_length=empty");
        assert_eq!(key_summary("private"), "key_given=true key_length=short");
        assert_eq!(
            key_summary("SyntheticPrivateKey"),
            "key_given=true key_length=medium"
        );
        assert_eq!(
            key_summary(&"x".repeat(80)),
            "key_given=true key_length=long"
        );
    }

    /// The time of a press is read from this clock.
    #[tokio::test]
    async fn the_clock_follows_the_sound_and_ignores_headers() {
        use super::super::dvr::tests::sample;
        use crate::buffer::RingBuffer;
        use rml_rtmp::time::RtmpTimestamp;
        let buffer = Arc::new(RingBuffer::with_defaults());
        let stats = Arc::new(StreamStats::new());
        let paused = Arc::new(AtomicBool::new(false));
        let server = RtmpServer::new(1935, buffer.clone(), stats.clone(), paused.clone());
        let mut lease = PublisherLease::new(server.active_publisher.clone());
        assert!(lease.try_acquire());
        let (mut session, _) = ServerSession::new(ServerSessionConfig::new()).unwrap();
        let builder = Arc::new(Mutex::new(GenerationTrackedGopBuilder::new()));
        let mut was_paused = false;
        for (video, kind, sent, clock) in [
            (true, [0x17, 1], 1_000, 1_000),
            (false, [0xaf, 1], 1_010, 1_010),
            // The picture stands still for four seconds.
            (false, [0xaf, 1], 5_000, 5_000),
            // Headers in the middle of a stream.
            (true, [0x17, 0], 0, 5_000),
            (false, [0xaf, 0], 0, 5_000),
            (true, [0x27, 1], 5_040, 5_040),
        ] {
            let (app_name, stream_key) = (String::new(), String::new());
            let data = Bytes::from_static(sample(&kind));
            let timestamp = RtmpTimestamp::new(sent);
            let event = if video {
                ServerSessionEvent::VideoDataReceived {
                    app_name,
                    stream_key,
                    data,
                    timestamp,
                }
            } else {
                ServerSessionEvent::AudioDataReceived {
                    app_name,
                    stream_key,
                    data,
                    timestamp,
                }
            };
            handle_session_event(
                &event,
                &mut tokio::io::sink(),
                &mut session,
                &buffer,
                &builder,
                &stats,
                &paused,
                &mut was_paused,
                &server.event_tx,
                &server.ingest_transaction,
                &mut lease,
                &mut server.turn(),
            )
            .await
            .unwrap();
            assert_eq!(stats.last_timestamp_ms.load(Ordering::SeqCst), clock);
        }
        assert_eq!(stats.first_timestamp_ms.load(Ordering::SeqCst), 1_000);
    }

    /// Saving one group can take seconds while an export writes to the same disk. Nothing that arrives
    /// meanwhile may push a group out of the queue, because that ends the recording.
    #[tokio::test]
    async fn a_slow_save_loses_no_group() {
        use super::super::dvr::tests::sample;
        use crate::buffer::RingBuffer;
        use rml_rtmp::time::RtmpTimestamp;
        let buffer = Arc::new(RingBuffer::with_defaults());
        let stats = Arc::new(StreamStats::new());
        let paused = Arc::new(AtomicBool::new(false));
        let server = RtmpServer::new(1935, buffer.clone(), stats.clone(), paused.clone());
        let mut slow = server.subscribe();
        let mut lease = PublisherLease::new(server.active_publisher.clone());
        assert!(lease.try_acquire());
        let (mut session, _) = ServerSession::new(ServerSessionConfig::new()).unwrap();
        let builder = Arc::new(Mutex::new(GenerationTrackedGopBuilder::new()));
        let mut was_paused = false;
        // Ten seconds with 50 pictures and 50 sound packets each.
        for t in (0..=10_000).step_by(20) {
            for video in [true, false] {
                let app_name = String::new();
                let stream_key = String::new();
                let timestamp = RtmpTimestamp::new(t);
                let event = if video {
                    let kind = if t % 1000 == 0 { 0x17 } else { 0x27 };
                    ServerSessionEvent::VideoDataReceived {
                        app_name,
                        stream_key,
                        data: Bytes::from_static(sample(&[kind, 1])),
                        timestamp,
                    }
                } else {
                    ServerSessionEvent::AudioDataReceived {
                        app_name,
                        stream_key,
                        data: Bytes::from_static(sample(&[0xaf, 1])),
                        timestamp,
                    }
                };
                handle_session_event(
                    &event,
                    &mut tokio::io::sink(),
                    &mut session,
                    &buffer,
                    &builder,
                    &stats,
                    &paused,
                    &mut was_paused,
                    &server.event_tx,
                    &server.ingest_transaction,
                    &mut lease,
                    &mut server.turn(),
                )
                .await
                .unwrap();
            }
        }
        for second in 0..10 {
            match slow.try_recv() {
                Ok(RtmpEvent::GopPushed { pts_ms, .. }) => assert_eq!(pts_ms, second * 1000),
                other => panic!("group {second} is gone: {other:?}"),
            }
        }
    }

    /// New sound settings in the middle of a group belong to the next one. The first header of a
    /// stream completes what is already there.
    #[test]
    fn a_new_sound_header_waits_until_the_open_group_is_closed() {
        use crate::buffer::RingBuffer;
        let buffer = RingBuffer::with_defaults();
        let mut builder = GenerationTrackedGopBuilder::new();
        let key = Bytes::from_static(&[0x17, 1, 0, 0, 0]);
        let video = |builder: &mut GenerationTrackedGopBuilder, data: &Bytes, ms| {
            let pushed = process_video_packet(builder, &buffer, data.clone(), ms);
            if let Some(header) = builder.waiting_aac_header(data, false) {
                buffer.set_aac_sequence_header(header);
            }
            pushed
        };
        let sound = |builder: &mut GenerationTrackedGopBuilder, data: &'static [u8], ms| {
            let data = Bytes::from_static(data);
            builder.push_audio_data(&data, Duration::from_millis(ms));
            let known = buffer.get_aac_sequence_header().is_some();
            if let Some(header) = builder.aac_header_due(&data, false, known) {
                buffer.set_aac_sequence_header(header);
            }
        };
        video(&mut builder, &Bytes::from_static(&[0x17, 0, 0, 0, 0, 1]), 0);
        video(&mut builder, &key, 0);
        sound(&mut builder, &[0xAF, 0, 1], 0);
        assert!(buffer.get_aac_sequence_header().is_some());
        sound(&mut builder, &[0xAF, 0, 2], 500);
        let old = video(&mut builder, &key, 1_000).unwrap().0;
        let new = video(&mut builder, &key, 2_000).unwrap().0;
        assert_eq!((old.epoch_id, new.epoch_id), (0, 1));
        let sound_of = |epoch| buffer.codec_headers_for_epoch(epoch).unwrap().1.unwrap();
        assert_eq!(sound_of(0), [0xAF, 0, 1]);
        assert_eq!(sound_of(1), [0xAF, 0, 2]);
    }

    /// A disk that hangs must not fill the memory. What still fits is saved, and then the recording
    /// ends.
    #[test]
    fn footage_that_waits_is_shared_and_limited() {
        use crate::buffer::RingBuffer;
        let buffer = RingBuffer::with_defaults();
        let mut queue = EventQueue::new();
        queue.max_bytes = 2_500;
        let mut recording = queue.events.subscribe();
        let group = |second: u64, bytes: usize| {
            let at = Duration::from_secs(second);
            let mut gop = Gop::new(at, at, Duration::from_secs(1));
            gop.frames.push(crate::video::MediaFrame {
                data: vec![1; bytes],
                timestamp_ms: at.as_millis() as u32,
                is_video: true,
            });
            let (pushed, item) = buffer.push_shared(gop);
            queue.send_group(pushed, item, None);
        };
        for second in 0..3 {
            group(second, 1_000);
        }
        assert_eq!(queue.waiting.load(Ordering::SeqCst), 2_000);
        for seq in 0..2 {
            let Ok(RtmpEvent::GopPushed { gop, .. }) = recording.try_recv() else {
                panic!("group {seq} still fitted");
            };
            assert!(Arc::ptr_eq(&gop.item, &buffer.share_seq_range(seq, seq)[0]));
        }
        assert!(matches!(recording.try_recv(), Ok(RtmpEvent::GroupLost)));
        assert_eq!(queue.waiting.load(Ordering::SeqCst), 0);
        // A single group larger than the limit is no reason to stop.
        group(3, 9_000);
        assert!(matches!(
            recording.try_recv(),
            Ok(RtmpEvent::GopPushed { seq: 3, .. })
        ));
    }

    /// The picture stands while the recording is paused and resumed, so no video packet tells the
    /// server about it. What was recorded before must not grow together with what comes after.
    #[tokio::test]
    async fn a_pause_without_video_packets_still_separates_the_footage() {
        use super::super::dvr::tests::sample;
        use crate::buffer::RingBuffer;
        use rml_rtmp::time::RtmpTimestamp;
        for sound_during_pause in [false, true] {
            let buffer = Arc::new(RingBuffer::with_defaults());
            let stats = Arc::new(StreamStats::new());
            let paused = Arc::new(AtomicBool::new(false));
            let server = RtmpServer::new(1935, buffer.clone(), stats.clone(), paused.clone());
            let mut lease = PublisherLease::new(server.active_publisher.clone());
            assert!(lease.try_acquire());
            let (mut session, _) = ServerSession::new(ServerSessionConfig::new()).unwrap();
            let builder = Arc::new(Mutex::new(GenerationTrackedGopBuilder::new()));
            let mut was_paused = false;
            let mut packets = vec![(true, 0, 0x17), (true, 200, 0x27)];
            packets.extend((0..60).map(|n| (false, 200 + n * 100, 0xaf)));
            packets.extend([(true, 6200, 0x27), (true, 7000, 0x17)]);
            packets.extend((1..5).map(|n| (true, 7000 + n * 200, 0x27)));
            packets.push((true, 8000, 0x17));
            for (video, t, kind) in packets {
                let in_pause = (2000..4000).contains(&t);
                if t == 2000 {
                    paused.store(true, Ordering::SeqCst);
                    stats.pauses.fetch_add(1, Ordering::SeqCst);
                } else if t == 4000 {
                    paused.store(false, Ordering::SeqCst);
                }
                if in_pause && !sound_during_pause {
                    continue;
                }
                let app_name = String::new();
                let stream_key = String::new();
                let data = Bytes::from_static(sample(match kind {
                    0x17 => &[0x17, 1],
                    0x27 => &[0x27, 1],
                    _ => &[0xaf, 1],
                }));
                let timestamp = RtmpTimestamp::new(t);
                let event = if video {
                    ServerSessionEvent::VideoDataReceived {
                        app_name,
                        stream_key,
                        data,
                        timestamp,
                    }
                } else {
                    ServerSessionEvent::AudioDataReceived {
                        app_name,
                        stream_key,
                        data,
                        timestamp,
                    }
                };
                handle_session_event(
                    &event,
                    &mut tokio::io::sink(),
                    &mut session,
                    &buffer,
                    &builder,
                    &stats,
                    &paused,
                    &mut was_paused,
                    &server.event_tx,
                    &server.ingest_transaction,
                    &mut lease,
                    &mut server.turn(),
                )
                .await
                .unwrap();
            }
            // Only the group that began after the pause. The open one from before it is dropped,
            // as with every pause.
            let rows = buffer.collect_seq_range(0, u64::MAX);
            assert_eq!(
                rows.len(),
                1,
                "sound during the pause: {sound_during_pause}"
            );
            assert_eq!(rows[0].gop.pts.as_millis(), 7000);
            assert_eq!(rows[0].gop.duration.as_millis(), 1000);
        }
    }

    #[tokio::test]
    async fn both_tracks_route_before_pause_and_truncated_media_revokes_pilot_history() {
        use super::super::dvr::tests::sample;
        use crate::buffer::{BufferConfig, RingBuffer, SourceId};
        use rml_rtmp::time::RtmpTimestamp;
        for pilot in [false, true] {
            let id = SourceId::from_u128(1).unwrap();
            let buffer = Arc::new(RingBuffer::with_source(BufferConfig::default(), id));
            let stats = Arc::new(StreamStats::new());
            let paused = Arc::new(AtomicBool::new(false));
            let feed = Arc::new(
                DvrFeed::new(
                    SourceId::from_u128(2).unwrap(),
                    Arc::new(super::super::dvr::tests::Zero),
                )
                .unwrap(),
            );
            let mut server = RtmpServer::new(1935, buffer.clone(), stats.clone(), paused.clone());
            if pilot {
                server = server.with_dvr(feed.clone());
            }
            let mut rx = server.subscribe();
            let mut lease = PublisherLease::new(server.active_publisher.clone());
            lease.feed = server.dvr.clone();
            assert!(lease.try_acquire());
            if pilot {
                lease.publisher = Some(feed.publish().unwrap());
            }
            let (mut session, _) = ServerSession::new(ServerSessionConfig::new()).unwrap();
            let builder = Arc::new(Mutex::new(GenerationTrackedGopBuilder::new()));
            let mut was_paused = false;
            let mut packets = vec![
                (true, 0, sample(&[0x17, 0])),
                (false, 0, sample(&[0xaf, 0])),
            ];
            for t in (0..=3000).step_by(200) {
                packets.push((
                    true,
                    t,
                    sample(&[if t % 1000 == 0 { 0x17 } else { 0x27 }, 1]),
                ));
                packets.push((false, t, sample(&[0xaf, 1])));
            }
            for (video, t, data) in packets {
                paused.store((1200..2000).contains(&t), Ordering::SeqCst);
                let timestamp = RtmpTimestamp::new(t);
                let data = Bytes::from_static(data);
                let event = if video {
                    ServerSessionEvent::VideoDataReceived {
                        app_name: String::new(),
                        stream_key: String::new(),
                        data,
                        timestamp,
                    }
                } else {
                    ServerSessionEvent::AudioDataReceived {
                        app_name: String::new(),
                        stream_key: String::new(),
                        data,
                        timestamp,
                    }
                };
                handle_session_event(
                    &event,
                    &mut tokio::io::sink(),
                    &mut session,
                    &buffer,
                    &builder,
                    &stats,
                    &paused,
                    &mut was_paused,
                    &server.event_tx,
                    &server.ingest_transaction,
                    &mut lease,
                    &mut server.turn(),
                )
                .await
                .unwrap();
            }
            if pilot {
                assert_eq!(feed.view().unwrap().snapshot().unwrap().len(), 3);
                assert_eq!(buffer.len(), 0);
                assert!(buffer.get_avc_sequence_header().is_none());
                assert_eq!(stats.audio_frames.load(Ordering::SeqCst), 0);
                let generation = feed.view().unwrap().generation();
                let truncated = ServerSessionEvent::AudioDataReceived {
                    app_name: String::new(),
                    stream_key: String::new(),
                    data: Bytes::from_static(&[0xaf]),
                    timestamp: RtmpTimestamp::new(3010),
                };
                handle_session_event(
                    &truncated,
                    &mut tokio::io::sink(),
                    &mut session,
                    &buffer,
                    &builder,
                    &stats,
                    &paused,
                    &mut was_paused,
                    &server.event_tx,
                    &server.ingest_transaction,
                    &mut lease,
                    &mut server.turn(),
                )
                .await
                .unwrap();
                {
                    let view = feed.view().unwrap();
                    assert_eq!(view.generation(), generation + 1);
                    assert_eq!(view.last_break(), Some(super::super::dvr::ReadError::Gap));
                    assert!(view.snapshot().unwrap().is_empty());
                }
                finish_publisher(
                    &mut lease,
                    &builder,
                    &buffer,
                    &stats,
                    &server.is_paused,
                    &server.event_tx,
                    &server.ingest_transaction,
                )
                .await;
                assert!(rx.try_recv().is_err());
                assert!(feed.view().unwrap().snapshot().unwrap().is_empty());
            } else {
                let rows = buffer.snapshot_seq_range(0, u64::MAX).unwrap().entries;
                assert!(rows.len() >= 2);
                assert!(rows.windows(2).all(|pair| pair[0].seq + 1 == pair[1].seq));
                assert!(buffer
                    .get_kept_gops()
                    .iter()
                    .flat_map(|g| &g.frames)
                    .all(|f| !(1200..2000).contains(&f.timestamp_ms)));
                assert!(rx.try_recv().is_ok());
            }
        }
    }

    #[test]
    fn no_port_is_claimed_before_the_first_bind() {
        use std::sync::atomic::Ordering::SeqCst;
        assert_eq!(StreamStats::new().rtmp_port.load(SeqCst), 0);
    }

    #[tokio::test]
    async fn a_port_that_becomes_free_clears_the_warning() {
        use crate::buffer::RingBuffer;
        use std::sync::atomic::Ordering::SeqCst;
        // Six ports in a row, as the server tries them. One that is already in use is just as busy.
        // The other program allows sharing, as RetakeForge itself did. On Windows that is what let a second one in.
        let first = TcpSocket::new_v4().unwrap();
        first.set_reuseaddr(true).unwrap();
        first.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let first = first.listen(1).unwrap();
        let port = first.local_addr().unwrap().port();
        let _rest: Vec<_> = (1..6)
            .filter_map(|n| std::net::TcpListener::bind(("127.0.0.1", port.saturating_add(n))).ok())
            .collect();
        let stats = Arc::new(StreamStats::new());
        let server = Arc::new(RtmpServer::new(
            port,
            Arc::new(RingBuffer::with_defaults()),
            stats.clone(),
            Arc::new(AtomicBool::new(false)),
        ));
        let tried = tokio::time::timeout(Duration::from_secs(5), server.start()).await;
        assert!(matches!(tried, Ok(Err(_))), "it shared a busy port");
        // Replay tells people one address for OBS, so it never moves to the next port.
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let after_busy = free.local_addr().unwrap().port();
        drop(free);
        let busy = std::net::TcpListener::bind(("127.0.0.1", after_busy.saturating_sub(1)));
        if let Ok(busy) = busy {
            let source = crate::buffer::SourceId::mint().unwrap();
            let feed = DvrFeed::new(source, Arc::new(std::time::Instant::now())).unwrap();
            let replay = RtmpServer::new(
                busy.local_addr().unwrap().port(),
                Arc::new(RingBuffer::with_defaults()),
                Arc::new(StreamStats::new()),
                Arc::new(AtomicBool::new(false)),
            )
            .with_dvr(Arc::new(feed));
            let tried = tokio::time::timeout(Duration::from_secs(2), replay.start()).await;
            assert!(matches!(tried, Ok(Err(_))), "it took another port");
        }
        // The app sets this and calls `start` again a few seconds later.
        stats.rtmp_bind_failed.store(true, SeqCst);
        drop(first);
        let again = server.clone();
        let running = tokio::spawn(async move { again.start().await });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while stats.rtmp_bind_failed.load(SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(stats.rtmp_port.load(SeqCst), port);
        running.abort();
    }

    #[test]
    fn test_server_creation() {
        use crate::buffer::RingBuffer;

        let buffer = Arc::new(RingBuffer::with_defaults());
        let stats = Arc::new(crate::StreamStats::new());
        let is_paused = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let server = RtmpServer::new(1935, buffer, stats, is_paused);

        assert_eq!(server.port, 1935);
        assert!(!server.is_running());
    }

    #[test]
    fn second_client_cannot_overlap_an_active_publisher() {
        let active = Arc::new(AtomicBool::new(false));
        let mut first = PublisherLease::new(Arc::clone(&active));
        let mut second = PublisherLease::new(Arc::clone(&active));

        assert!(first.try_acquire());
        assert!(!second.try_acquire());
        assert!(active.load(Ordering::SeqCst));
    }

    #[test]
    fn video_arrival_stamps_freshness_before_raising_the_live_flag() {
        // Ordering invariant: an observer that sees the flag set can never read a stale stamp from
        // a previous session, so `ingest_is_live` cannot report a stale session as live.
        let stats = crate::StreamStats::new();
        stats
            .last_video_arrival_epoch_us
            .store(10, Ordering::SeqCst);
        stats.is_streaming.store(false, Ordering::SeqCst);

        mark_video_arrival(&stats, 5_000_000);

        assert_eq!(
            stats.last_video_arrival_epoch_us.load(Ordering::SeqCst),
            5_000_000
        );
        assert!(stats.is_streaming.load(Ordering::SeqCst));
        assert!(stats.ingest_is_live(5_000_000));
    }

    #[test]
    fn video_arrival_leaves_completed_gop_metrics_untouched() {
        // Liveness and playback-ready evidence stay separate signals.
        let stats = crate::StreamStats::new();
        stats.last_gop_arrival_epoch_us.store(777, Ordering::SeqCst);
        stats
            .last_gop_assembly_us
            .store(8_300_000, Ordering::SeqCst);

        mark_video_arrival(&stats, 5_000_000);

        assert_eq!(stats.last_gop_arrival_epoch_us.load(Ordering::SeqCst), 777);
        assert_eq!(stats.last_gop_assembly_us.load(Ordering::SeqCst), 8_300_000);
    }

    #[test]
    fn a_rejected_second_publisher_cannot_mark_ingest_live() {
        // The publish-request arm rejects and returns before any stats store, and the video arm
        // drops payload from a lease-less client. Reproduce that ordering against the lease.
        let active = Arc::new(AtomicBool::new(false));
        let mut first = PublisherLease::new(Arc::clone(&active));
        let mut second = PublisherLease::new(Arc::clone(&active));
        assert!(first.try_acquire());
        assert!(!second.try_acquire());

        let stats = crate::StreamStats::new();
        if second.is_held() {
            mark_video_arrival(&stats, 5_000_000);
        }
        assert!(!stats.is_streaming.load(Ordering::SeqCst));
        assert!(!stats.ingest_is_live(5_000_000));

        // The lease holder's video does mark it live.
        if first.is_held() {
            mark_video_arrival(&stats, 5_000_000);
        }
        assert!(stats.ingest_is_live(5_000_000));
    }

    #[test]
    fn publisher_disconnect_drop_releases_lease_for_next_client() {
        let active = Arc::new(AtomicBool::new(false));
        {
            let mut disconnected = PublisherLease::new(Arc::clone(&active));
            assert!(disconnected.try_acquire());
        }
        let mut next = PublisherLease::new(Arc::clone(&active));
        assert!(next.try_acquire());
    }

    fn process_video_packet(
        builder: &mut GenerationTrackedGopBuilder,
        buffer: &crate::buffer::RingBuffer,
        data: Bytes,
        timestamp_ms: u64,
    ) -> Option<(PushedGop, Arc<SequencedGop>)> {
        let generation = buffer.ingest_generation();
        let completed =
            builder.push_video_data(&data, Duration::from_millis(timestamp_ms), generation);
        let published = completed.and_then(|gop| push_completed_if_current(buffer, gop));
        if let Some(header) = builder.avc_header_due(&data, false) {
            buffer.set_avc_sequence_header(header);
        }
        published
    }

    #[test]
    fn avc_a_to_b_boundary_keeps_preceding_gop_on_epoch_a() {
        use crate::buffer::RingBuffer;

        let buffer = RingBuffer::with_defaults();
        let mut builder = GenerationTrackedGopBuilder::new();
        let avc_a = Bytes::from_static(&[0x17, 0x00, 0, 0, 0, 0xAA]);
        let avc_b = Bytes::from_static(&[0x17, 0x00, 0, 0, 0, 0xBB]);
        let keyframe = Bytes::from_static(&[0x17, 0x01, 0, 0, 0, 0xA1]);
        let inter = Bytes::from_static(&[0x27, 0x01, 0, 0, 0, 0xA2]);

        assert!(process_video_packet(&mut builder, &buffer, avc_a.clone(), 0).is_none());
        // The header alone is no footage. It stays with the keyframe it describes.
        assert!(process_video_packet(&mut builder, &buffer, keyframe.clone(), 1).is_none());
        assert!(process_video_packet(&mut builder, &buffer, inter, 33).is_none());

        assert!(process_video_packet(&mut builder, &buffer, avc_b.clone(), 1_000).is_none());
        let preceding_a = process_video_packet(&mut builder, &buffer, keyframe.clone(), 1_001)
            .expect("the first B keyframe completes the preceding A GOP");
        assert_eq!(preceding_a.0.epoch_id, 0);
        assert!(preceding_a
            .1
            .gop
            .frames
            .iter()
            .any(|frame| frame.data.ends_with(&[0xA1])));
        assert_eq!(
            buffer.codec_headers_for_epoch(0),
            Some((Some(avc_a.to_vec()), None))
        );

        let following_b = process_video_packet(&mut builder, &buffer, keyframe, 2_001)
            .expect("next keyframe completes the first B GOP");
        assert_eq!(following_b.0.epoch_id, 1);
        assert_eq!(
            buffer.codec_headers_for_epoch(1),
            Some((Some(avc_b.to_vec()), None))
        );
    }

    #[test]
    fn clear_discards_completed_pre_clear_partial_gop() {
        use crate::buffer::RingBuffer;

        let buffer = RingBuffer::with_defaults();
        let mut builder = GenerationTrackedGopBuilder::new();
        let keyframe = Bytes::from_static(&[0x17, 0x01, 0, 0, 0, 1]);
        let inter = Bytes::from_static(&[0x27, 0x01, 0, 0, 0, 2]);
        let generation = buffer.ingest_generation();
        assert!(builder
            .push_video_data(&keyframe, Duration::ZERO, generation)
            .is_none());
        assert!(builder
            .push_video_data(&inter, Duration::from_millis(33), generation)
            .is_none());

        buffer.clear_and_reseed(0);
        let completed = builder
            .push_video_data(
                &keyframe,
                Duration::from_secs(1),
                buffer.ingest_generation(),
            )
            .expect("post-clear keyframe completes the stale partial GOP");
        assert!(push_completed_if_current(&buffer, completed).is_none());
        assert!(buffer.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn concurrent_publishers_emit_in_ring_sequence_order() {
        use crate::buffer::RingBuffer;
        use crate::video::Gop;

        let buffer = Arc::new(RingBuffer::with_defaults());
        let transaction = Arc::new(Mutex::new(()));
        let events = Arc::new(std::sync::Mutex::new(Vec::new()));
        let barrier = Arc::new(tokio::sync::Barrier::new(3));
        let mut tasks = Vec::new();
        for pts in [10u64, 20] {
            let buffer = Arc::clone(&buffer);
            let transaction = Arc::clone(&transaction);
            let events = Arc::clone(&events);
            let barrier = Arc::clone(&barrier);
            tasks.push(tokio::spawn(async move {
                barrier.wait().await;
                let _guard = transaction.lock().await;
                let pushed = buffer.push_next(Gop::new(
                    Duration::from_millis(pts),
                    Duration::from_millis(pts),
                    Duration::from_secs(1),
                ));
                events.lock().unwrap().push(pushed.seq);
            }));
        }
        barrier.wait().await;
        for task in tasks {
            task.await.unwrap();
        }

        let event_seqs = events.lock().unwrap().clone();
        let ring_seqs = buffer
            .collect_seq_range(0, u64::MAX)
            .into_iter()
            .map(|item| item.seq)
            .collect::<Vec<_>>();
        assert_eq!(event_seqs, vec![0, 1]);
        assert_eq!(ring_seqs, event_seqs);
    }

    #[test]
    fn pre_clear_generation_event_is_rejected_after_clear() {
        use crate::buffer::RingBuffer;

        let buffer = RingBuffer::with_defaults();
        let gop = crate::video::Gop::new(
            Duration::from_secs(1),
            Duration::from_secs(1),
            Duration::from_secs(1),
        );
        let (pushed, item) = buffer.push_shared(gop);
        let queue = EventQueue::new();
        let mut events = queue.events.subscribe();
        queue.send_group(pushed, item, None);
        let event = events.try_recv().unwrap();
        assert!(gop_generation_is_current(
            pushed.generation,
            buffer.ingest_generation()
        ));

        buffer.clear_and_reseed(0);
        let RtmpEvent::GopPushed { generation, .. } = event else {
            unreachable!();
        };
        assert!(!gop_generation_is_current(
            generation,
            buffer.ingest_generation()
        ));
    }

    #[tokio::test]
    async fn probe_closing_before_handshake_is_not_an_error() {
        use crate::buffer::RingBuffer;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let stream = TcpStream::connect(addr).await.unwrap();
            drop(stream);
        });

        let (stream, _) = listener.accept().await.unwrap();
        let buffer = Arc::new(RingBuffer::with_defaults());
        let stats = Arc::new(StreamStats::new());
        let is_paused = Arc::new(AtomicBool::new(false));
        let server = RtmpServer::new(0, buffer.clone(), stats.clone(), is_paused.clone());
        let result = handle_client(
            stream,
            buffer,
            stats,
            is_paused,
            EventQueue::new(),
            Arc::new(Mutex::new(())),
            Arc::new(AtomicBool::new(false)),
            None,
            server.turn(),
        )
        .await;
        client.await.unwrap();
        assert!(
            result.is_ok(),
            "unexpected error on empty probe: {result:?}"
        );
    }

    #[tokio::test]
    async fn half_handshake_closing_is_still_an_error() {
        use crate::buffer::RingBuffer;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let client = tokio::spawn(async move {
            let mut stream = TcpStream::connect(addr).await.unwrap();
            stream.write_all(&[0x03, 0x00, 0x00, 0x00]).await.unwrap();
            stream.flush().await.unwrap();
            drop(stream);
        });

        let (stream, _) = listener.accept().await.unwrap();
        let buffer = Arc::new(RingBuffer::with_defaults());
        let stats = Arc::new(StreamStats::new());
        let is_paused = Arc::new(AtomicBool::new(false));
        let server = RtmpServer::new(0, buffer.clone(), stats.clone(), is_paused.clone());
        let result = handle_client(
            stream,
            buffer,
            stats,
            is_paused,
            EventQueue::new(),
            Arc::new(Mutex::new(())),
            Arc::new(AtomicBool::new(false)),
            None,
            server.turn(),
        )
        .await;
        client.await.unwrap();
        assert!(
            matches!(result, Err(RtmpError::Handshake(_))),
            "expected handshake error on partial handshake, got {result:?}"
        );
    }

    #[tokio::test]
    async fn partial_open_group_at_pause_is_discarded_even_when_stream_stops_while_paused() {
        use crate::buffer::RingBuffer;

        let buffer = Arc::new(RingBuffer::with_defaults());
        let stats = Arc::new(StreamStats::new());
        let is_paused = Arc::new(AtomicBool::new(false));
        let server = RtmpServer::new(0, buffer.clone(), stats.clone(), is_paused.clone());
        let mut rx = server.subscribe();
        let builder = Arc::new(Mutex::new(GenerationTrackedGopBuilder::new()));
        let mut lease = PublisherLease {
            active: Arc::new(AtomicBool::new(true)),
            held: true,
            feed: None,
            publisher: None,
        };

        let keyframe = Bytes::from_static(&[0x17, 0x01, 0x00, 0x00, 0x00, 0x65]);
        let inter = Bytes::from_static(&[0x27, 0x01, 0x00, 0x00, 0x00, 0x41]);
        let gen = buffer.ingest_generation();

        // Build and complete GOP 0 (0ms..1000ms), leaving GOP 1 (1000ms..1500ms) partial/open.
        {
            let mut b = builder.lock().await;
            assert!(b
                .push_video_data(&keyframe, Duration::from_millis(0), gen)
                .is_none());
            assert!(b
                .push_video_data(&inter, Duration::from_millis(500), gen)
                .is_none());
            let completed = b
                .push_video_data(&keyframe, Duration::from_millis(1000), gen)
                .expect("second keyframe completes GOP 0");
            publish_completed_gop(
                completed,
                &buffer,
                &stats,
                &server.event_tx,
                &server.ingest_transaction,
            )
            .await;
            assert!(b
                .push_video_data(&inter, Duration::from_millis(1500), gen)
                .is_none());
        }

        // Pause while GOP 1 is still open, enqueue PauseReached, then OBS stops while paused.
        let sent = server
            .pause_and_fence(|| {
                is_paused.store(true, Ordering::SeqCst);
                let epoch = stats.pauses.fetch_add(1, Ordering::SeqCst) + 1;
                Ok(Some((epoch, 1)))
            })
            .await
            .unwrap();
        assert_eq!(sent, 1);

        finish_publisher(
            &mut lease,
            &builder,
            &buffer,
            &stats,
            &is_paused,
            &server.event_tx,
            &server.ingest_transaction,
        )
        .await;

        // Only GOP 0 (completed before Pause), PauseReached(1), and StreamStopped appear; partial GOP 1 is discarded.
        assert!(matches!(
            rx.try_recv(),
            Ok(RtmpEvent::GopPushed {
                seq: 0,
                after_pause_epoch: None,
                ..
            })
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(RtmpEvent::PauseReached {
                epoch: 1,
                ticket: 1
            })
        ));
        assert!(matches!(rx.try_recv(), Ok(RtmpEvent::StreamStopped { .. })));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn pause_reached_with_full_group_queue_does_not_evict_oldest_group() {
        let buffer = crate::buffer::RingBuffer::new(crate::buffer::BufferConfig::default());
        let queue = EventQueue::with_limits(3, 1024 * 1024);
        let mut rx = queue.events.subscribe();

        let push = |sec: u64| {
            let mut gop = Gop::new(
                Duration::from_secs(sec),
                Duration::from_secs(sec),
                Duration::from_secs(1),
            );
            gop.frames.push(crate::video::MediaFrame {
                data: vec![sec as u8; 512],
                timestamp_ms: (sec * 1000) as u32,
                is_video: true,
            });
            let (pushed, item) = buffer.push_shared(gop);
            queue.send_group(pushed, item, None);
        };

        // Fill the group queue to its exact limit (3 groups).
        for sec in 0..3 {
            push(sec);
        }
        assert_eq!(queue.waiting_groups.load(Ordering::SeqCst), 3);

        // Control events (PauseReached, ResumeReached, StreamStopped) have slots of their own
        // and must NOT push out seq 0 when the group queue is full.
        assert_eq!(
            queue.send(RtmpEvent::PauseReached {
                epoch: 1,
                ticket: 1
            }),
            1
        );
        assert_eq!(
            queue.send(RtmpEvent::ResumeReached {
                new_segment: true,
                press_ms: Some(3000),
                ticket: 2,
                recording_run: 1,
            }),
            1
        );
        // A 4th GOP beyond max_groups emits GroupLost without evicting seq 0..2.
        push(3);
        assert_eq!(
            queue.send(RtmpEvent::StreamStopped { last_pts_ms: 4000 }),
            1
        );

        for expected_seq in 0..3 {
            assert!(
                matches!(
                    rx.try_recv(),
                    Ok(RtmpEvent::GopPushed { seq, .. }) if seq == expected_seq
                ),
                "expected queued GOP {expected_seq} without lag/eviction"
            );
        }
        assert!(matches!(
            rx.try_recv(),
            Ok(RtmpEvent::PauseReached {
                epoch: 1,
                ticket: 1
            })
        ));
        assert!(matches!(
            rx.try_recv(),
            Ok(RtmpEvent::ResumeReached {
                new_segment: true,
                ticket: 2,
                recording_run: 1,
                ..
            })
        ));
        assert!(matches!(rx.try_recv(), Ok(RtmpEvent::GroupLost)));
        assert!(matches!(
            rx.try_recv(),
            Ok(RtmpEvent::StreamStopped { last_pts_ms: 4000 })
        ));
        assert_eq!(queue.waiting_groups.load(Ordering::SeqCst), 0);
    }
}
