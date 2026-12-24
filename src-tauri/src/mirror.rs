//! Backend-driven camera mirror for the Linux live-monitor input.
//!
//! WebKitGTK's getUserMedia capture pipeline cannot decode v4l2loopback devices
//! (upstream WebKit bug 319781, incompatible DMABuf caps), so on Linux an FFmpeg
//! subprocess reads the virtual-camera device directly, emits MJPEG on stdout, and
//! this module retains only the latest frame (drop-old backpressure, no queue).
//! Frames travel to the viewport over `rfcache` (`/mirror/frame`) or base64 invoke.
//!
//! This is monitor-only and never enters ingest, the ring buffer, or any take.
//! If no frame fetch occurs for `IDLE_STOP_MS`, the reader thread stops the capture
//! process group; all teardown paths (stop command, idle, Drop on exit) terminate the
//! process group with SIGKILL so FFmpeg never outlives the app.

use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

/// No frame fetch for this long and the reader tears the capture down by itself.
const IDLE_STOP_MS: u64 = 10_000;
/// stderr bytes retained for error surfacing (ffmpeg writes progress + errors there).
const STDERR_TAIL_BYTES: usize = 4096;
/// Target capture size: 960 wide, height auto (even). ~25 KB JPEG per frame at q=5.
const SCALE_ARGS: &str = "scale=960:-2";

/// One completed JPEG, ready to serve.
pub struct Frame {
    pub seq: u64,
    pub jpeg: Vec<u8>,
}

/// Discovery result: the v4l2 device path plus its human name (for the log / badge).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredDevice {
    pub path: PathBuf,
    pub name: String,
}

/// Find a capture device to mirror. Device-neutral by contract: OBS Virtual Camera is
/// preferred by default, but any matching capture device can be mirrored.
#[cfg(target_os = "linux")]
pub fn find_capture_device() -> Result<DiscoveredDevice, String> {
    let sys = PathBuf::from("/sys/class/video4linux");
    let mut entries: Vec<DiscoveredDevice> = Vec::new();
    let read_dir = std::fs::read_dir(&sys)
        .map_err(|e| format!("cannot enumerate v4l2 devices ({}): {e}", sys.display()))?;
    for entry in read_dir.flatten() {
        let Ok(name_bytes) = std::fs::read(entry.path().join("name")) else {
            continue;
        };
        let name = String::from_utf8_lossy(&name_bytes).trim().to_string();
        if name.is_empty() {
            continue;
        }
        // Prefer the OBS virtual camera (the standard RetakeForge setup); otherwise keep
        // any device as a fallback candidate so a renamed loopback still works.
        let path = PathBuf::from("/dev").join(
            entry
                .file_name()
                .into_string()
                .unwrap_or_else(|_| String::from("video999")),
        );
        entries.push(DiscoveredDevice { path, name });
    }
    entries
        .iter()
        .find(|d| d.name.eq_ignore_ascii_case("OBS Virtual Camera"))
        .or_else(|| entries.first())
        .cloned()
        .ok_or_else(|| {
            "no v4l2 capture device found (is OBS running with its virtual camera output on?)"
                .to_string()
        })
}

#[cfg(not(target_os = "linux"))]
pub fn find_capture_device() -> Result<DiscoveredDevice, String> {
    Err(String::from(
        "backend camera mirror is Linux-only; this platform uses the in-webview camera",
    ))
}

/// Incremental MJPEG stream parser: fed arbitrary stdout chunks, emits complete JPEGs
/// (SOI `FF D8` … EOI `FF D9`). Safe against entropy data: inside a JPEG scan, `FF` is
/// always followed by `00` stuffing or an RST marker (`D0`-`D7`), so `FF D8`/`FF D9` occur
/// only at real frame boundaries.
#[derive(Default)]
pub struct MjpegParser {
    buf: Vec<u8>,
    in_frame: bool,
}

impl MjpegParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one read; returns every frame COMPLETED by this chunk (may be none, may be many).
    pub fn feed(&mut self, chunk: &[u8]) -> Vec<Vec<u8>> {
        self.buf.extend_from_slice(chunk);
        let mut frames = Vec::new();
        loop {
            if !self.in_frame {
                let Some(soi) = find(&self.buf, &[0xFF, 0xD8]) else {
                    // Keep a tail in case a SOI is split across reads.
                    self.buf.drain(..self.buf.len().saturating_sub(1));
                    return frames;
                };
                self.buf.drain(..soi);
                self.in_frame = true;
            }
            let Some(eoi) = find(&self.buf[2..], &[0xFF, 0xD9]) else {
                // Unbounded growth guard: a JPEG is ~25 KB at our scale; 16 MB of
                // SOI-without-EOI means the stream is garbage — drop it and resync.
                if self.buf.len() > 16 * 1024 * 1024 {
                    self.buf.clear();
                    self.in_frame = false;
                }
                return frames;
            };
            // eoi is an index into buf[2..]; convert to a buf index (+2), then include the
            // two EOI bytes (+2).
            let end = eoi + 4;
            frames.push(self.buf.drain(..end).collect());
            self.in_frame = false;
        }
    }
}

/// First index of `needle` in `haystack`, or None.
fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len()).find(|&i| &haystack[i..i + needle.len()] == needle)
}

/// Shared state between the reader thread and the serving side.
struct Shared {
    frame: Mutex<Option<Vec<u8>>>,
    frame_seq: AtomicU64,
    last_fetch_ms: AtomicU64,
    /// Set false when the reader exits (idle stop, ffmpeg exit, or spawn failure).
    alive: AtomicBool,
    /// Bounded ffmpeg stderr tail for error surfacing.
    stderr_tail: Mutex<Vec<u8>>,
    /// Reader's terminal reason, set exactly once when alive flips false.
    exit_reason: Mutex<Option<String>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// A running capture. Kill ordering: process-group SIGKILL (never relies on ffmpeg
/// cooperating), then wait to reap; the reader thread unwinds on stdout EOF.
pub struct MirrorHandle {
    shared: Arc<Shared>,
    pid: u32,
    child: Mutex<std::process::Child>,
    device: DiscoveredDevice,
    started: Instant,
    /// Total frames captured (for status/fps); shared with the reader thread.
    frames_total: Arc<AtomicU64>,
}

impl MirrorHandle {
    /// Discover the device and spawn the FFmpeg capture. Errors are named states
    /// (no device, ffmpeg missing) so the UI can say exactly what is wrong.
    pub fn start() -> Result<Self, String> {
        let device = find_capture_device()?;
        let self_frames_total = Arc::new(AtomicU64::new(0));
        let args: Vec<String> = vec![
            String::from("-hide_banner"),
            String::from("-loglevel"),
            String::from("warning"),
            String::from("-f"),
            String::from("v4l2"),
            String::from("-framerate"),
            String::from("15"),
            String::from("-i"),
            device.path.display().to_string(),
            String::from("-vf"),
            format!("fps=15,{SCALE_ARGS}"),
            String::from("-q:v"),
            String::from("5"),
            String::from("-f"),
            String::from("mjpeg"),
            String::from("pipe:1"),
        ];

        let mut command = retakeforge::host_command::host_command("ffmpeg");
        command
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        // Own process group so teardown can SIGKILL ffmpeg AND any descendants.
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and performs no allocation.
            unsafe {
                command.pre_exec(|| {
                    if libc::setpgid(0, 0) == 0 {
                        Ok(())
                    } else {
                        Err(std::io::Error::last_os_error())
                    }
                });
            }
        }

        let mut child = command.spawn().map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => {
                String::from("ffmpeg not found on PATH (required for the camera mirror)")
            }
            _ => format!("failed to start ffmpeg: {e}"),
        })?;
        let pid = child.id();
        let mut stdout = child.stdout.take().expect("piped stdout");
        let mut stderr = child.stderr.take().expect("piped stderr");

        let shared = Arc::new(Shared {
            frame: Mutex::new(None),
            frame_seq: AtomicU64::new(0),
            last_fetch_ms: AtomicU64::new(now_ms()), // grace window before idle stop
            alive: AtomicBool::new(true),
            stderr_tail: Mutex::new(Vec::with_capacity(STDERR_TAIL_BYTES)),
            exit_reason: Mutex::new(None),
        });

        // stderr drainer: keeps a bounded tail so ffmpeg never blocks on a full pipe.
        {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("mirror-stderr".into())
                .spawn(move || {
                    let mut buf = [0u8; 512];
                    loop {
                        match stderr.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => {
                                let mut tail = shared.stderr_tail.lock().unwrap();
                                tail.extend_from_slice(&buf[..n]);
                                let len = tail.len();
                                if len > STDERR_TAIL_BYTES {
                                    tail.drain(..len - STDERR_TAIL_BYTES);
                                }
                            }
                        }
                    }
                })
                .expect("spawn mirror-stderr thread");
        }

        // Reader loop: blocking reads → parse → latest-frame slot → idle check.
        {
            let shared = Arc::clone(&shared);
            let pid = pid;
            let frames_total = Arc::clone(&self_frames_total);
            std::thread::Builder::new()
                .name("mirror-reader".into())
                .spawn(move || {
                    let mut parser = MjpegParser::new();
                    let mut buf = [0u8; 64 * 1024];
                    let mut frames_seen: u64 = 0;
                    let mut window_start = Instant::now();
                    loop {
                        match stdout.read(&mut buf) {
                            Ok(0) | Err(_) => {
                                let tail = String::from_utf8_lossy(&shared.stderr_tail.lock().unwrap())
                                    .lines()
                                    .last()
                                    .unwrap_or("")
                                    .to_string();
                                let reason = if tail.is_empty() {
                                    String::from("ffmpeg exited (no stderr)")
                                } else {
                                    format!("ffmpeg exited: {tail}")
                                };
                                tracing::warn!(target: "retakeforge::mirror", "capture ended: {reason}");
                                shared.alive.store(false, Ordering::SeqCst);
                                *shared.exit_reason.lock().unwrap() = Some(reason);
                                break;
                            }
                            Ok(n) => {
                                for jpeg in parser.feed(&buf[..n]) {
                                    // Idle auto-stop BEFORE storing: a fetch that never
                                    // comes must not keep the capture alive.
                                    let idle = now_ms().saturating_sub(
                                        shared.last_fetch_ms.load(Ordering::SeqCst),
                                    ) > IDLE_STOP_MS;
                                    if idle {
                                        kill_group(pid);
                                        let reason = String::from("idle stop (no frame fetches)");
                                        tracing::info!(target: "retakeforge::mirror", "{reason}");
                                        shared.alive.store(false, Ordering::SeqCst);
                                        *shared.exit_reason.lock().unwrap() = Some(reason);
                                        return;
                                    }
                                    let mut slot = shared.frame.lock().unwrap();
                                    *slot = Some(jpeg);
                                    drop(slot);
                                    shared.frame_seq.fetch_add(1, Ordering::SeqCst);
                                    frames_total.fetch_add(1, Ordering::Relaxed);
                                    frames_seen += 1;
                                    if frames_seen % 75 == 0 {
                                        let fps = 75.0 / window_start.elapsed().as_secs_f64().max(0.001);
                                        window_start = Instant::now();
                                        tracing::debug!(target: "retakeforge::mirror", "capture healthy: {frames_seen} frames, {fps:.1} fps observed");
                                    }
                                }
                            }
                        }
                    }
                })
                .expect("spawn mirror-reader thread");
        }

        tracing::info!(target: "retakeforge::mirror", "mirror started: device {} ({}) pid={pid}", device.path.display(), device.name);
        Ok(Self {
            shared,
            pid,
            child: Mutex::new(child),
            device,
            started: Instant::now(),
            frames_total: self_frames_total,
        })
    }

    /// Latest frame, if one has arrived; refreshes the idle clock (this IS the fetch).
    pub fn latest_frame(&self) -> Option<Frame> {
        self.shared.last_fetch_ms.store(now_ms(), Ordering::SeqCst);
        let seq = self.shared.frame_seq.load(Ordering::SeqCst);
        let jpeg = self.shared.frame.lock().unwrap().clone()?;
        Some(Frame { seq, jpeg })
    }

    pub fn status(&self) -> MirrorStatus {
        MirrorStatus {
            running: self.shared.alive.load(Ordering::SeqCst),
            device: Some(self.device.name.clone()),
            frame_seq: self.shared.frame_seq.load(Ordering::SeqCst),
            error: self.shared.exit_reason.lock().unwrap().clone(),
        }
    }

    fn kill_group(&self) {
        kill_group(self.pid);
    }
}

impl Drop for MirrorHandle {
    fn drop(&mut self) {
        self.kill_group();
        // After SIGKILL, wait is fast; ignore errors (already reaped / never spawned).
        if let Ok(mut child) = self.child.lock() {
            let _ = child.wait();
        }
        tracing::info!(target: "retakeforge::mirror", "mirror stopped (ran {}s, {} frames)",
            self.started.elapsed().as_secs(), self.frames_total.load(Ordering::SeqCst));
    }
}

fn kill_group(pid: u32) {
    #[cfg(unix)]
    {
        if let Ok(pgid) = i32::try_from(pid) {
            // SAFETY: signal-only syscall on a pid we own.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
    }
}

/// Serializable status for the `mirror_status` command.
#[derive(Debug, Clone, serde::Serialize)]
pub struct MirrorStatus {
    pub running: bool,
    pub device: Option<String>,
    pub frame_seq: u64,
    pub error: Option<String>,
}

/// Snapshot helper used when no handle is running.
pub fn idle_status(error: Option<String>) -> MirrorStatus {
    MirrorStatus {
        running: false,
        device: None,
        frame_seq: 0,
        error,
    }
}

/// Baseline poll interval for the frontend (~15 fps capture); the seq short-circuits
/// let the poller back off when frames stop. Documentation anchor only — the live values
/// are the frontend's `MIRROR_POLL_MS` (VirtualCamMonitor.tsx); they must move together.
#[allow(dead_code)]
pub const POLL_INTERVAL_MS: u64 = 66;

/// No new frame seq for this long means the capture is starved even though the process
/// is alive. Documentation anchor only — the live value is the frontend's
/// `MIRROR_STALL_MS`; they must move together.
#[allow(dead_code)]
pub const STALL_AFTER_MS: u64 = 3_000;

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg_marker(i: u8) -> Vec<u8> {
        // Minimal fake "JPEG": SOI + a payload byte + EOI.
        vec![0xFF, 0xD8, i, 0xFF, 0xD9]
    }

    #[test]
    fn parser_extracts_whole_frames_from_one_chunk() {
        let mut p = MjpegParser::new();
        let mut input = Vec::new();
        input.extend_from_slice(&jpeg_marker(1));
        input.extend_from_slice(&jpeg_marker(2));
        let frames = p.feed(&input);
        assert_eq!(frames, vec![jpeg_marker(1), jpeg_marker(2)]);
    }

    #[test]
    fn parser_reassembles_frames_split_across_reads() {
        let mut p = MjpegParser::new();
        let frame = jpeg_marker(7);
        let (a, b) = frame.split_at(3); // split mid-EOI
        assert!(p.feed(a).is_empty());
        let frames = p.feed(b);
        assert_eq!(frames, vec![frame]);
    }

    #[test]
    fn parser_discards_leading_garbage_and_interframe_noise() {
        let mut p = MjpegParser::new();
        let mut input = vec![0x00, 0x12, 0x34];
        input.extend_from_slice(&jpeg_marker(1));
        input.extend_from_slice(&[0xAA, 0xBB]); // garbage between frames is skipped
        input.extend_from_slice(&jpeg_marker(2));
        let frames = p.feed(&input);
        assert_eq!(frames, vec![jpeg_marker(1), jpeg_marker(2)]);
    }

    #[test]
    fn parser_ignores_ffd9_like_payload_only_inside_markers() {
        // FF D9 appearing in entropy-coded data is impossible per JPEG stuffing, but a
        // naive parser would also mis-split on FF D8 INSIDE a frame payload — our fake
        // frames keep payloads marker-free; assert a partial frame stays buffered.
        let mut p = MjpegParser::new();
        assert!(p.feed(&[0xFF, 0xD8, 0x01, 0x02]).is_empty());
        assert_eq!(
            p.feed(&[0xFF, 0xD9]),
            vec![vec![0xFF, 0xD8, 0x01, 0x02, 0xFF, 0xD9]]
        );
    }

    #[test]
    fn parser_holds_partial_soi_tail() {
        let mut p = MjpegParser::new();
        assert!(p.feed(&[0x99, 0xFF]).is_empty());
        assert_eq!(
            p.feed(&[0xD8, 0x55, 0xFF, 0xD9]),
            vec![vec![0xFF, 0xD8, 0x55, 0xFF, 0xD9]]
        );
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn device_discovery_reads_sysfs() {
        // On any Linux box this must at least not panic; the result depends on hardware.
        let _ = find_capture_device();
    }
}
