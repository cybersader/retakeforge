//! Local files only. Replay admits explicitly named, closed-data events, never
//! general tracing messages (including RTMP keys and third-party debug output).
use chrono::{SecondsFormat, Utc};
use std::{
    fmt,
    io::{self, Write},
    path::PathBuf,
    sync::{
        atomic::{AtomicU64, Ordering::Relaxed},
        Mutex,
    },
    time::{Duration, Instant},
};
use tracing::{Event, Level, Subscriber};
use tracing_appender::{
    non_blocking::{ErrorCounter, NonBlocking, NonBlockingBuilder, WorkerGuard},
    rolling,
};
use tracing_subscriber::{
    fmt::{format::Writer, FmtContext, FormatEvent, FormatFields},
    prelude::*,
    registry::LookupSpan,
    EnvFilter,
};

static SESSION: AtomicU64 = AtomicU64::new(0);
pub static BUFFER: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

// The page owns the practice, not its replaceable reader. Stay in the same
// session through relocks, an undo, temporary review and wake recovery.
pub fn playback(code: &str) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    // Undo of a Stop goes on with the session that the Stop ended.
    static LAST: AtomicU64 = AtomicU64::new(0);
    static AGAIN: AtomicU64 = AtomicU64::new(0);
    match code {
        "undo_to_held" | "undo_to_playing" if SESSION.load(Relaxed) == 0 => {
            AGAIN.store(LAST.load(Relaxed), Relaxed);
        }
        // A new start is never the old practice, whatever happened to an Undo before it.
        "undo_no_camera" | "press_start" | "press_same" => AGAIN.store(0, Relaxed),
        "playback_warming" | "playback_playing" | "playback_gesture" | "playback_waking"
            if SESSION.load(Relaxed) == 0 =>
        {
            BUFFER.store(0, Relaxed);
            let again = AGAIN.swap(0, Relaxed);
            if again != 0 {
                SESSION.store(again, Relaxed);
                tracing::info!(name: "rf.delay_again", reason="undo");
            } else {
                SESSION.store(NEXT.fetch_add(1, Relaxed), Relaxed);
                tracing::info!(name: "rf.delay_start", reason=code);
            }
        }
        "playback_stopped" | "playback_identify" | "playback_unsupported"
            if SESSION.load(Relaxed) != 0 =>
        {
            tracing::info!(name: "rf.delay_end", reason=code);
            LAST.store(SESSION.swap(0, Relaxed), Relaxed);
        }
        _ => (),
    }
}
pub static CAMERA: AtomicU64 = AtomicU64::new(0);
static WORKER: Mutex<Option<(WorkerGuard, ErrorCounter)>> = Mutex::new(None);
const LIMIT: u64 = 20_000_000;

struct Line {
    start: Instant,
    program: &'static str,
    run: u64,
}
impl<S: Subscriber + for<'a> LookupSpan<'a>, N: for<'a> FormatFields<'a> + 'static>
    FormatEvent<S, N> for Line
{
    fn format_event(
        &self,
        ctx: &FmtContext<'_, S, N>,
        mut out: Writer<'_>,
        event: &Event<'_>,
    ) -> fmt::Result {
        let meta = event.metadata();
        let code = meta.name().strip_prefix("rf.");

        write!(
            out,
            "{} {} program={} version={} run={:016x} mono_us={} ",
            Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true),
            meta.level(),
            self.program,
            env!("CARGO_PKG_VERSION"),
            self.run,
            self.start.elapsed().as_micros()
        )?;
        for (name, id) in [
            ("session", SESSION.load(Relaxed)),
            ("camera", CAMERA.load(Relaxed)),
        ] {
            if id != 0 || self.program == "replay" {
                write!(out, "{name}={id} ")?;
            }
        }
        write!(
            out,
            "component={} event={} ",
            meta.target(),
            code.unwrap_or("message")
        )?;
        if meta.level() <= &Level::WARN {
            let file = meta
                .file()
                .unwrap_or("unknown")
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default();
            write!(out, "at={file}:{} ", meta.line().unwrap_or_default())?;
        }
        ctx.field_format().format_fields(out.by_ref(), event)?;
        writeln!(out)
    }
}

// Only the appender thread opens, rotates, stats or writes the file. Count the
// existing bytes after a relaunch too. Leave room for one final limit notice.
struct Daily {
    root: PathBuf,
    prefix: &'static str,
    file: Option<rolling::RollingFileAppender>,
    day: Option<chrono::NaiveDate>,
    capped: bool,
    bytes: u64,
}
impl Write for Daily {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let today = Utc::now().date_naive();
        if self.day != Some(today) {
            self.file = None; // Release yesterday before pruning, including on Windows.
            self.day = Some(today);
            let path = self.root.join(format!("{}.{today}", self.prefix));
            let keep: usize = std::env::var("RETAKEFORGE_LOG_KEEP_DAYS")
                .ok()
                .and_then(|s| s.parse().ok())
                .filter(|&n| n > 0)
                .unwrap_or(14);
            let _ = std::fs::create_dir_all(&self.root);
            self.file = rolling::Builder::new()
                .rotation(rolling::Rotation::DAILY)
                .filename_prefix(self.prefix)
                // The appender always prunes to n-1 before opening. On a relaunch
                // today already occupies a slot, even with just one day retained.
                .max_log_files(keep.saturating_add(usize::from(path.exists())))
                .build(&self.root)
                .ok();
            self.bytes = path.metadata().map_or(0, |m| m.len());
            // A previous launch may have reached the cap on a large line.
            use io::{Read, Seek, SeekFrom};
            let mut tail = [0; 64];
            if std::fs::File::open(path).is_ok_and(|mut f| {
                f.seek(SeekFrom::End(-64)).is_ok() && f.read_exact(&mut tail).is_ok()
            }) && tail.ends_with(b"event=daily_limit bytes=20000000\n")
            {
                self.bytes = LIMIT;
            }
        }
        let Some(file) = &mut self.file else {
            return Ok(line.len());
        };
        if !self.capped {
            return file.write(line);
        }
        if self.bytes < LIMIT {
            if self.bytes + line.len() as u64 + 512 >= LIMIT {
                let text = String::from_utf8_lossy(line);
                if let Some((header, _)) = text
                    .split_once(" component=")
                    .filter(|(h, _)| self.bytes + h.len() as u64 + 64 <= LIMIT)
                {
                    writeln!(
                        file,
                        "{header} component=local_log event=daily_limit bytes={LIMIT}"
                    )?;
                }
                self.bytes = LIMIT;
            } else {
                file.write_all(line)?;
                self.bytes += line.len() as u64;
            }
        }
        Ok(line.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.file.as_mut().map_or(Ok(()), Write::flush)
    }
}

// A stalled filesystem must not hold the first window or the exit callback.
fn bounded<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx.recv_timeout(Duration::from_millis(150)).ok()
}

pub fn root() -> (PathBuf, crate::log_paths::LogRootKind) {
    use crate::log_paths::{platform_app_data, resolve_log_root, LogRootKind, SystemLogEnv};
    static ROOT: std::sync::OnceLock<(PathBuf, LogRootKind)> = std::sync::OnceLock::new();
    ROOT.get_or_init(|| {
        bounded(|| resolve_log_root(&std::env::current_dir().unwrap_or_default(), &SystemLogEnv))
            .unwrap_or_else(|| {
                (
                    platform_app_data(&SystemLogEnv)
                        .unwrap_or_default()
                        .join("logs"),
                    LogRootKind::Fallback,
                )
            })
    })
    .clone()
}

fn file_filter(path: PathBuf) -> Option<EnvFilter> {
    bounded(move || {
        use io::Read;
        if !path.is_file() {
            return None;
        }
        let mut text = String::new();
        std::fs::File::open(path)
            .ok()?
            .take(16384)
            .read_to_string(&mut text)
            .ok()?;
        let line = text
            .lines()
            .map(str::trim)
            .find(|s| !s.is_empty() && !s.starts_with('#'))?;
        EnvFilter::try_new(line).ok()
    })
    .flatten()
}

fn worker(sink: impl Write + Send + 'static) -> NonBlocking {
    let (writer, guard) = NonBlockingBuilder::default()
        .buffered_lines_limit(2048)
        .lossy(true)
        .finish(sink);
    *WORKER.lock().unwrap() = Some((guard, writer.error_counter()));
    writer
}

pub fn start(root: PathBuf, replay: bool) {
    let start = Instant::now();
    let (program, prefix) = if replay {
        ("replay", "replay.log")
    } else {
        ("studio", "retakeforge.log")
    };
    let (filter, source) = if let Ok(filter) = EnvFilter::try_from_default_env() {
        (filter, "RUST_LOG")
    } else if let Some(filter) = file_filter(root.join("log-filter")) {
        (filter, "log-filter")
    } else {
        (EnvFilter::new("info"), "default")
    };
    let studio_filter = (!replay).then(|| match source {
        "log-filter" => format!("logs/log-filter → {filter}"),
        "RUST_LOG" => "RUST_LOG env".to_owned(),
        _ => "default (info)".to_owned(),
    });
    let run = getrandom::u64().unwrap_or_else(|_| Utc::now().timestamp_micros() as u64);
    let writer = worker(Daily {
        root,
        prefix,
        file: None,
        day: None,
        bytes: 0,
        capped: replay || source == "default",
    });
    let file = tracing_subscriber::fmt::layer()
        .event_format(Line {
            start,
            program,
            run,
        })
        .with_ansi(false)
        .with_writer(writer)
        .log_internal_errors(false)
        .with_filter(tracing_subscriber::filter::filter_fn(move |meta| {
            !replay || meta.name().starts_with("rf.")
        }));
    let console = (!replay).then(|| tracing_subscriber::fmt::layer().compact());
    tracing_subscriber::registry()
        .with(filter)
        .with(console)
        .with(file)
        .init();
    tracing::info!(name: "rf.start", system=std::env::consts::OS, arch=std::env::consts::ARCH, filter=source);
    if let Some(filter) = studio_filter {
        tracing::info!(target: "observability", "Log filter: {filter}");
    }
}

// Tauri calls process::exit, so a guard on main's stack alone would not drain.
pub fn finish(reason: &'static str) {
    if let Some((guard, counter)) = WORKER.lock().unwrap().take() {
        tracing::info!(name: "rf.end", reason, dropped=counter.dropped_lines());
        bounded(move || drop(guard));
    }
}

// A Save ID can be a persistent file identifier. Give it a different alias per launch.
pub fn save_id(operation: &str) -> u64 {
    use std::hash::{BuildHasher, RandomState};
    static KEY: std::sync::LazyLock<RandomState> = std::sync::LazyLock::new(RandomState::new);
    KEY.hash_one(operation)
}

/// Safe log label for a filesystem path: keeps only known app-generated names (project IDs,
/// spool files, settings/project JSON) and collapses user-chosen paths to their file extension
/// so user filenames and directory paths never enter the log.
pub fn path_hint(path: &std::path::Path) -> String {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        if name.starts_with("project-")
            || name.starts_with("spool-")
            || name.ends_with(".gopspool")
            || matches!(
                name,
                "project.json"
                    | "project.json.bak"
                    | "settings.json"
                    | "projects"
                    | "autosave"
                    | "archived-projects"
            )
        {
            return name.to_string();
        }
    }
    match path.extension().and_then(|ext| ext.to_str()) {
        Some(ext)
            if !ext.is_empty()
                && ext.len() <= 12
                && ext.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            format!(".{}", ext.to_ascii_lowercase())
        }
        _ => "file".to_string(),
    }
}

/// Reduce FFmpeg stderr to a system-level error label without paths, filenames, or chapter titles.
pub fn sanitize_ffmpeg_error(stderr: &str) -> &'static str {
    let lower = stderr.to_ascii_lowercase();
    if lower.contains("no space left")
        || lower.contains("disk full")
        || lower.contains("disk quota exceeded")
    {
        "No space left on device"
    } else if lower.contains("permission denied") || lower.contains("read-only file system") {
        "Permission denied"
    } else if lower.contains("no such file or directory") {
        "No such file or directory"
    } else if lower.contains("invalid data found") {
        "Invalid media data"
    } else if lower.contains("error writing")
        || lower.contains("error closing file")
        || lower.contains("error muxing")
    {
        "Write failed"
    } else if lower.contains("input/output error") {
        "Input/output error"
    } else {
        "FFmpeg exited with error"
    }
}

/// Count repeated failures from a background loop or poll so the log writes one line on first
/// failure and reports the repeat count when the failure clears instead of repeating each poll.
#[derive(Default)]
pub struct RepeatCounter {
    count: AtomicU64,
}

impl RepeatCounter {
    pub const fn new() -> Self {
        Self {
            count: AtomicU64::new(0),
        }
    }

    /// Record one failure. Returns true only on the first failure of a streak.
    pub fn record_failure(&self) -> bool {
        self.count.fetch_add(1, Relaxed) == 0
    }

    /// Clear the streak after a success. Returns how many repeated failures were suppressed.
    pub fn record_recovery(&self) -> u64 {
        self.count.swap(0, Relaxed).saturating_sub(1)
    }
}

pub fn screen(private: bool, only_tv: bool) {
    static LAST: AtomicU64 = AtomicU64::new(0);
    let kind = if only_tv {
        1
    } else if private {
        2
    } else {
        3
    };
    if LAST.swap(kind, Relaxed) != kind {
        tracing::info!(name: "rf.screen", kind=match kind { 1 => "only_tv", 2 => "private", _ => "shared_or_unknown" });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, process::Command, sync::mpsc};

    #[test]
    fn private_replay_file() {
        // Exercise the actual global subscriber, away from other parallel tests.
        if std::env::var_os("RF_TEST_LOG_CHILD").is_none() {
            assert!(Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "local_log::tests::private_replay_file"])
                .env("RF_TEST_LOG_CHILD", "1")
                .env("RUST_LOG", "trace")
                .status()
                .unwrap()
                .success());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        start(dir.path().to_owned(), true);
        let secrets = [
            "ClipTitle",
            "PrivateName",
            "NoteText",
            "SN12345",
            "token=secret",
            "cookie=private",
            "10.23.44.99",
            "rtmp://host/key",
            "/home/example/v",
            "pair=028511",
        ];
        let text = secrets.join(" ");
        tracing::warn!(target: "retakeforge::rtmp", key=%text, "{}", text);
        for level in ["fault", "event", "warn", "error", "debug", "info"] {
            crate::commands::log_frontend(
                level.into(),
                text.clone(),
                None,
                Some(text.clone()),
                None,
            )
            .unwrap();
        }
        crate::commands::log_frontend("fault".into(), "page_error".into(), Some(32), None, None)
            .unwrap();
        crate::commands::log_frontend(
            "event".into(),
            "delay_playing".into(),
            None,
            None,
            Some(7250),
        )
        .unwrap();
        #[cfg(target_os = "linux")]
        {
            let code = crate::capture::supervisor::ffmpeg_code(
                format!("{text}: Permission denied\nConversion failed!").as_bytes(),
            );
            assert_eq!(code, "Permission denied");
            tracing::warn!(name: "rf.ffmpeg_exit", last=code);
        }
        finish("test");
        let log = fs::read_to_string(
            fs::read_dir(dir.path())
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path(),
        )
        .unwrap();
        for secret in secrets {
            assert!(!log.contains(secret));
        }
        assert!(log.contains("event=page_fault at=commands.rs:") && log.contains("page_error"));
        assert!(log.contains("code=\"delay_playing\" ms=7250"));
        assert!(log.contains("event=end"));
        assert!(log.lines().all(|s| s.contains("program=replay")
            && s.contains(" run=")
            && s.contains(" mono_us=")));
    }

    #[test]
    fn cap_survives_restart() {
        if std::env::var("RETAKEFORGE_LOG_KEEP_DAYS").as_deref() != Ok("1") {
            assert!(Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "local_log::tests::cap_survives_restart"])
                .env("RETAKEFORGE_LOG_KEEP_DAYS", "1")
                .status()
                .unwrap()
                .success());
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir
            .path()
            .join(format!("replay.log.{}", Utc::now().date_naive()));
        fs::File::create(&path)
            .unwrap()
            .set_len(LIMIT - 520)
            .unwrap();
        for _ in 0..2 {
            let mut daily = Daily {
                root: dir.path().to_owned(),
                prefix: "replay.log",
                file: None,
                day: None,
                capped: true,
                bytes: 0,
            };
            daily
                .write_all(b"stamp INFO run=1 component=test event=test\n")
                .unwrap();
            daily.flush().unwrap();
        }
        use io::{Read, Seek, SeekFrom};
        let mut file = fs::File::open(path).unwrap();
        file.seek(SeekFrom::Start(LIMIT - 520)).unwrap();
        let mut tail = String::new();
        file.read_to_string(&mut tail).unwrap();
        assert_eq!(tail.matches("daily_limit").count(), 1);
        assert!(tail.len() <= 520);
    }

    #[test]
    fn reader_recovery_preserves_the_page_session_until_a_final_stop() {
        playback("playback_warming");
        let first = SESSION.load(Relaxed);
        assert_ne!(first, 0);
        for state in ["playing", "warming", "waking", "parked", "playing"] {
            playback(&format!("playback_{state}"));
            assert_eq!(SESSION.load(Relaxed), first);
        }
        for state in ["stopped", "unsupported", "identify"] {
            playback(&format!("playback_{state}"));
            assert_eq!(SESSION.load(Relaxed), 0);
            playback("playback_warming");
            assert!(SESSION.load(Relaxed) > first);
        }
        // Stop and Undo: the same session. A start after it, or after an Undo that failed: a new one.
        for back in ["undo_to_held", "undo_to_playing"] {
            let before = SESSION.load(Relaxed);
            for code in ["playback_identify", back, "playback_warming"] {
                playback(code);
            }
            assert_eq!(SESSION.load(Relaxed), before);
            for code in ["playback_warming", back, "playback_playing"] {
                playback(code);
            }
            assert_eq!(SESSION.load(Relaxed), before);
            for code in ["playback_identify", "playback_warming"] {
                playback(code);
            }
            let next = SESSION.load(Relaxed);
            assert!(next > before);
            for code in [
                "playback_identify",
                back,
                "undo_no_camera",
                "playback_warming",
            ] {
                playback(code);
            }
            let failed = SESSION.load(Relaxed);
            assert!(failed > next);
            // The answer to a failed Undo can be missing. The next press on Start still begins a new one.
            for code in ["playback_identify", back, "press_start", "playback_warming"] {
                playback(code);
            }
            assert!(SESSION.load(Relaxed) > failed);
        }
        playback("playback_identify");
    }

    #[test]
    fn log_filter_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("log-filter");
        assert!(file_filter(path.clone()).is_none());
        fs::write(
            &path,
            " # sample\n\n  info,retakeforge::capture=debug \ntrace",
        )
        .unwrap();
        let filter = file_filter(path.clone()).unwrap().to_string();
        assert!(filter.contains("retakeforge::capture=debug") && !filter.contains("trace"));
        fs::write(&path, " # disabled").unwrap();
        assert!(file_filter(path).is_none());
    }

    #[test]
    fn blocked_disk_drops_instead_of_waiting() {
        struct Blocked(mpsc::Receiver<()>);
        impl Write for Blocked {
            fn write(&mut self, line: &[u8]) -> io::Result<usize> {
                let _ = self.0.recv();
                Ok(line.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        // A full queue tests loss. An almost empty one tests the guard's longer
        // flush wait, which a full shutdown queue would inadvertently skip.
        for lines in [4096, 1] {
            let (release, gate) = mpsc::channel();
            let (done, result) = mpsc::channel();
            std::thread::spawn(move || {
                let mut writer = worker(Blocked(gate));
                for _ in 0..lines {
                    writer.write_all(b"line").unwrap();
                }
                finish("test");
                let _ = done.send(writer.error_counter().dropped_lines());
            });
            let dropped = result
                .recv_timeout(Duration::from_millis(500))
                .expect("capture or shutdown blocked");
            drop(release);
            assert_eq!(dropped > 0, lines > 2048);
        }
    }

    #[test]
    fn first_start_missing_log_dir_writes_no_stderr() {
        if std::env::var_os("RF_TEST_MISSING_DIR_CHILD").is_none() {
            let out = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "local_log::tests::first_start_missing_log_dir_writes_no_stderr",
                ])
                .env("RF_TEST_MISSING_DIR_CHILD", "1")
                .output()
                .unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(out.status.success(), "child failed: {stderr}");
            assert!(
                !stderr.contains("Error reading the log directory/files"),
                "unexpected rolling appender stderr: {stderr}"
            );
            assert!(stderr.is_empty(), "expected empty stderr, got: {stderr}");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let fresh = dir.path().join("fresh").join("logs");
        assert!(!fresh.exists());
        start(fresh.clone(), true);
        tracing::info!(name: "rf.start_check", ok = true);
        finish("test");
        let entries: Vec<_> = fs::read_dir(&fresh).unwrap().collect();
        assert_eq!(entries.len(), 1);
    }

    #[test]
    fn path_hint_and_ffmpeg_sanitizer_drop_user_names_and_paths() {
        assert_eq!(
            path_hint(std::path::Path::new(
                "/home/alice/Videos/CANARY_EXPORT_99.mp4"
            )),
            ".mp4"
        );
        assert_eq!(
            path_hint(std::path::Path::new("/tmp/data/projects/project-4")),
            "project-4"
        );
        assert_eq!(
            path_hint(std::path::Path::new("/tmp/data/spool/spool-123.gopspool")),
            "spool-123.gopspool"
        );
        let stderr =
            "Chapter #0:0: title : CANARY_CHAP_99\n/home/alice/CANARY_EXPORT_99.mp4: Permission denied";
        let summary = sanitize_ffmpeg_error(stderr);
        assert_eq!(summary, "Permission denied");
        assert!(!summary.contains("CANARY"));
        assert!(!summary.contains("/home/"));
    }

    #[test]
    fn repeat_counter_logs_first_failure_and_counts_suppressed_repeats() {
        let counter = RepeatCounter::new();
        assert!(counter.record_failure());
        assert!(!counter.record_failure());
        assert!(!counter.record_failure());
        assert_eq!(counter.record_recovery(), 2);
        assert_eq!(counter.record_recovery(), 0);
        assert!(counter.record_failure());
        assert_eq!(counter.record_recovery(), 0);
    }
}
