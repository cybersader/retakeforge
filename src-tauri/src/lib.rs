//! RetakeForge Core Library
//!
//! Core functionality for RetakeForge, usable by both the Tauri app and the CLI tool.
//! - Ring buffer for storing H.264 GOPs
//! - Segment/Take metadata layer
//! - Edit decision list (EDL)
//! - RTMP server for OBS ingestion
//! - Settings persistence

pub mod buffer;
pub mod diag;
pub mod diving;
pub mod edit;
pub mod host_command;
pub mod host_sleep;
pub mod log_redact;
pub mod marker_types;
pub mod media_backend;
pub mod remote_share;
pub mod rtmp;
pub mod segment;
pub mod settings;
pub mod stitcher;
pub mod updater;
pub mod video;

// Re-export commonly used types
pub use buffer::RingBuffer;
pub use video::{Gop, KeyframeDetector};

/// A marker (bookmark) placed at a buffer position
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct Marker {
    pub id: u64,
    pub timestamp_ms: u64,
    pub label: Option<String>,
    /// Which MarkerType created this marker (links to MarkerType.id)
    #[serde(default = "default_marker_type_id")]
    pub marker_type_id: String,
}

fn default_marker_type_id() -> String {
    "bookmark".to_string()
}

// Re-export from main.rs types that the CLI needs
// (StreamStats lives in main.rs, so we duplicate the minimal version here)
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering};

/// How long after the last accepted video message ingest still reads live. Retained at 3s (the
/// historical value) on purpose: the fix is WHICH event is timed, not how long the window is.
pub const INGEST_LIVE_WINDOW_US: u64 = 3_000_000;

/// Real-time streaming statistics (shared between main app and CLI)
pub struct StreamStats {
    pub bytes_received: AtomicU64,
    pub video_frames: AtomicU64,
    pub audio_frames: AtomicU64,
    pub last_timestamp_ms: AtomicU64,
    pub first_timestamp_ms: AtomicU64,
    pub is_streaming: AtomicBool,
    /// How often the recording was paused since the app started. The RTMP server compares it, so
    /// it also notices a pause that began and ended while nothing arrived.
    pub pauses: AtomicU64,
    /// The RTMP server could not bind ANY port in its fallback range — almost always another
    /// RetakeForge instance (or a kernel-zombie socket) is holding them. Surfaced to the UI so
    /// "no stream" is explained, not silent.
    pub rtmp_bind_failed: AtomicBool,
    /// The port the RTMP server actually bound. Usually the configured 1935, but if that was busy
    /// the server falls back to the next free port (1936…) and stores it here so the OBS panel can
    /// tell the user where to point the stream. It is 0 until the first bind, so nobody shows a guess.
    pub rtmp_port: AtomicU16,

    // Pipeline latency tracking (microseconds for precision)
    /// Last GOP assembly duration (first frame → completion) in microseconds
    pub last_gop_assembly_us: AtomicU64,
    /// Last buffer push duration (including lock wait) in microseconds
    pub last_buffer_push_us: AtomicU64,
    /// Last fMP4 mux duration in microseconds
    pub last_mux_us: AtomicU64,
    /// Wall-clock time of last GOP arrival (microseconds since epoch)
    pub last_gop_arrival_epoch_us: AtomicU64,
    /// Wall-clock time (microseconds since epoch) the last lease-held VIDEO MESSAGE was accepted.
    /// This is ingest LIVENESS evidence and deliberately not playback-ready evidence: it is stamped
    /// per video message (~frame cadence), before the pause branch and after the publisher-lease
    /// check, so it is independent of GOP completion and of assignment pause. Do not confuse it
    /// with `last_gop_arrival_epoch_us`, which is stamped once per COMPLETED GOP (keyframe cadence)
    /// and remains the playback-ready / pipeline-timing signal.
    pub last_video_arrival_epoch_us: AtomicU64,
    /// Telemetry mirror of the highest published GOP identity plus one. Identity allocation is
    /// owned by `RingBuffer`; this value is never an allocator.
    pub gops_completed: AtomicU64,
    /// pts (ms) of the most recently completed GOP (the "now" edge of the ring buffer).
    /// Stored alongside `gops_completed` (`rtmp/server.rs`) and used by Delay Loop drift measurement.
    pub latest_gop_pts_ms: AtomicU64,
}

impl StreamStats {
    pub fn new() -> Self {
        Self {
            pauses: AtomicU64::new(0),
            bytes_received: AtomicU64::new(0),
            video_frames: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            last_timestamp_ms: AtomicU64::new(0),
            first_timestamp_ms: AtomicU64::new(u64::MAX),
            is_streaming: AtomicBool::new(false),
            rtmp_bind_failed: AtomicBool::new(false),
            rtmp_port: AtomicU16::new(0),
            last_gop_assembly_us: AtomicU64::new(0),
            last_buffer_push_us: AtomicU64::new(0),
            last_mux_us: AtomicU64::new(0),
            last_gop_arrival_epoch_us: AtomicU64::new(0),
            last_video_arrival_epoch_us: AtomicU64::new(0),
            gops_completed: AtomicU64::new(0),
            latest_gop_pts_ms: AtomicU64::new(0),
        }
    }

    /// A new stream counts its bytes and its time from the beginning. With the bytes of an earlier one
    /// over the first seconds of this one, the bitrate would be many times too high.
    pub fn begin_stream(&self) {
        self.bytes_received.store(0, Ordering::SeqCst);
        self.video_frames.store(0, Ordering::SeqCst);
        self.audio_frames.store(0, Ordering::SeqCst);
        self.last_timestamp_ms.store(0, Ordering::SeqCst);
        self.first_timestamp_ms.store(u64::MAX, Ordering::SeqCst);
    }

    pub fn reset(&self) {
        self.bytes_received.store(0, Ordering::SeqCst);
        self.video_frames.store(0, Ordering::SeqCst);
        self.audio_frames.store(0, Ordering::SeqCst);
        self.last_timestamp_ms.store(0, Ordering::SeqCst);
        self.first_timestamp_ms.store(u64::MAX, Ordering::SeqCst);
        self.is_streaming.store(false, Ordering::SeqCst);
        self.last_gop_assembly_us.store(0, Ordering::SeqCst);
        self.last_buffer_push_us.store(0, Ordering::SeqCst);
        self.last_mux_us.store(0, Ordering::SeqCst);
        self.last_gop_arrival_epoch_us.store(0, Ordering::SeqCst);
        self.last_video_arrival_epoch_us.store(0, Ordering::SeqCst);
        // `gops_completed` is a process-lifetime identity high-water mirror, not session state.
        self.latest_gop_pts_ms.store(0, Ordering::SeqCst);
    }

    /// Is lease-held video ARRIVING right now?
    ///
    /// Two conjunctive conditions, and neither is sufficient alone:
    ///   1. `is_streaming` — a publisher currently holds the lease and has sent video. It is
    ///      cleared in exactly one place, `finish_publisher` (`rtmp/server.rs`), which every
    ///      client teardown path runs (clean `PublishStreamFinished`, EOF, and error exit), so a
    ///      stopped stream reads dead immediately rather than after a timeout.
    ///   2. freshness — a video message landed within `INGEST_LIVE_WINDOW_US`. This is what
    ///      catches a wedged/half-open connection that stops sending without ever closing, where
    ///      condition 1 alone would stay true forever.
    ///
    /// Deliberately measured on VIDEO MESSAGES, not completed GOPs. Video messages arrive at frame
    /// cadence (~33ms at 30fps), so a 3s window holds tens of frames of slack regardless of the
    /// encoder's keyframe interval. The previous GOP-arrival formula raced the keyframe interval:
    /// at an 8.3s OBS "auto" keyframe it alternated ~3s live / ~5.3s dead forever while OBS was
    /// streaming perfectly, which is what made the Start Recording affordance flicker.
    ///
    /// LIVENESS ONLY. It says nothing about whether a playable GOP exists yet — with a long
    /// keyframe interval video flows for seconds before the first GOP completes. Consumers that
    /// need playback-ready evidence must read `gop_count` / `last_gop_arrival_epoch_us`, which are
    /// unchanged. Buffer length is never liveness: a full ring survives a stopped stream.
    pub fn ingest_is_live(&self, now_us: u64) -> bool {
        if !self.is_streaming.load(Ordering::SeqCst) {
            return false;
        }
        let last = self.last_video_arrival_epoch_us.load(Ordering::SeqCst);
        // `last == 0` means no video message was ever accepted under this session, so a lease held
        // without payload is not live. `saturating_sub` keeps a backwards wall-clock step from
        // underflowing; a stamp "in the future" reads fresh, which is safe because reaching here
        // already required a publisher to be holding the lease.
        last > 0 && now_us.saturating_sub(last) < INGEST_LIVE_WINDOW_US
    }

    pub fn streaming_duration_ms(&self) -> u64 {
        let first = self.first_timestamp_ms.load(Ordering::SeqCst);
        let last = self.last_timestamp_ms.load(Ordering::SeqCst);
        if first == u64::MAX || last < first {
            0
        } else {
            last - first
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_reset_preserves_gop_identity_high_water() {
        let stats = StreamStats::new();
        stats.gops_completed.store(42, Ordering::SeqCst);
        stats.reset();
        assert_eq!(stats.gops_completed.load(Ordering::SeqCst), 42);
    }

    /// A publishing session: lease-held video landed at `arrived_us`.
    fn publishing(arrived_us: u64) -> StreamStats {
        let stats = StreamStats::new();
        stats
            .last_video_arrival_epoch_us
            .store(arrived_us, Ordering::SeqCst);
        stats.is_streaming.store(true, Ordering::SeqCst);
        stats
    }

    const T0: u64 = 1_700_000_000_000_000; // arbitrary fixed epoch; tests never read the clock

    #[test]
    fn ingest_stays_live_across_an_eight_second_gop_when_video_keeps_arriving() {
        // The reported defect: OBS at a 250-frame "auto" keyframe emits one GOP every ~8.3s, so a
        // completed-GOP timeout alternated live/dead forever. Video messages keep arriving at
        // frame cadence throughout, so liveness must never drop across the whole GOP.
        let stats = publishing(T0);
        let gop_interval_us = 8_300_000u64;
        let frame_interval_us = 33_333u64;
        let mut now = T0;
        let mut frames = 0u32;
        while now < T0 + gop_interval_us {
            now += frame_interval_us;
            stats
                .last_video_arrival_epoch_us
                .store(now, Ordering::SeqCst);
            assert!(
                stats.ingest_is_live(now),
                "ingest went dead {}us into an 8.3s GOP while video was still arriving",
                now - T0
            );
            frames += 1;
        }
        assert!(
            frames > 200,
            "expected frame-cadence sampling, got {frames}"
        );
        // No GOP ever completed in this window, so the old signal would have been dead for ~5.3s.
        assert_eq!(stats.last_gop_arrival_epoch_us.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn ingest_is_dead_when_the_publisher_stopped_even_with_a_recent_stamp() {
        // `finish_publisher` clears the flag on every teardown path. A stamp from microseconds ago
        // must not keep the UI live: stop detection is the flag, not a timeout.
        let stats = publishing(T0);
        assert!(stats.ingest_is_live(T0 + 1_000));
        stats.is_streaming.store(false, Ordering::SeqCst);
        assert!(!stats.ingest_is_live(T0 + 1_000));
    }

    #[test]
    fn ingest_is_dead_when_video_was_never_received() {
        let stats = StreamStats::new();
        assert!(!stats.ingest_is_live(T0));
        // A lease held with no payload yet is still not live: the zero stamp is not "just now".
        stats.is_streaming.store(true, Ordering::SeqCst);
        assert!(!stats.ingest_is_live(T0));
    }

    #[test]
    fn ingest_goes_dead_when_video_stalls_without_the_connection_closing() {
        // Half-open socket: no FIN, so the flag is still set. Freshness is what catches it.
        let stats = publishing(T0);
        assert!(stats.ingest_is_live(T0 + INGEST_LIVE_WINDOW_US - 1));
        assert!(!stats.ingest_is_live(T0 + INGEST_LIVE_WINDOW_US));
        assert!(!stats.ingest_is_live(T0 + INGEST_LIVE_WINDOW_US + 1));
        assert!(!stats.ingest_is_live(T0 + 60_000_000));
    }

    #[test]
    fn ingest_stays_live_while_assignment_is_paused() {
        // Pause stops feeding the GOP builder, so no GOP completes and the old signal decayed to
        // dead. The stamp is written before the pause branch, so liveness is unaffected.
        let stats = publishing(T0);
        let mut now = T0;
        for _ in 0..300 {
            now += 33_333;
            stats
                .last_video_arrival_epoch_us
                .store(now, Ordering::SeqCst);
        }
        assert_eq!(stats.last_gop_arrival_epoch_us.load(Ordering::SeqCst), 0);
        assert!(stats.ingest_is_live(now));
    }

    #[test]
    fn ingest_is_dead_after_reset_clears_the_session() {
        let stats = publishing(T0);
        assert!(stats.ingest_is_live(T0));
        stats.reset();
        assert_eq!(stats.last_video_arrival_epoch_us.load(Ordering::SeqCst), 0);
        assert!(!stats.is_streaming.load(Ordering::SeqCst));
        assert!(!stats.ingest_is_live(T0));
    }

    #[test]
    fn ingest_liveness_survives_a_backwards_clock_step_without_underflowing() {
        // A wall-clock correction can make `now` precede the stamp. Saturating arithmetic must not
        // wrap into a huge age (which would read dead) or panic.
        let stats = publishing(T0);
        assert!(stats.ingest_is_live(T0 - 5_000_000));
    }

    #[test]
    fn ingest_liveness_ignores_completed_gop_evidence_entirely() {
        // A stale GOP stamp must not resurrect liveness, and a fresh one must not mask a stop.
        let stats = publishing(T0);
        stats
            .last_gop_arrival_epoch_us
            .store(T0 + 1_000, Ordering::SeqCst);
        stats.is_streaming.store(false, Ordering::SeqCst);
        assert!(!stats.ingest_is_live(T0 + 1_000));

        let stats = publishing(T0);
        stats.last_gop_arrival_epoch_us.store(0, Ordering::SeqCst);
        assert!(stats.ingest_is_live(T0));
    }
}
