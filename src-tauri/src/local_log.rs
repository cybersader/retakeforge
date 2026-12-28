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
    time::Instant,
};
use tracing::{Event, Level, Subscriber};
use tracing_appender::{
    non_blocking::{ErrorCounter, NonBlockingBuilder, WorkerGuard},
    rolling,
};
use tracing_subscriber::{
    fmt::{format::Writer, FmtContext, FormatEvent, FormatFields},
    prelude::*,
    registry::LookupSpan,
    EnvFilter,
};

pub static SESSION: AtomicU64 = AtomicU64::new(0);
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

        write!(out, "{} {} program={} version={} run={:016x} mono_us={} session={} camera={} component={} event={} ",
            Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true), meta.level(), self.program,
            env!("CARGO_PKG_VERSION"), self.run, self.start.elapsed().as_micros(), SESSION.load(Relaxed), CAMERA.load(Relaxed),
            meta.target(), code.unwrap_or("message"))?;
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
    bytes: u64,
}
impl Write for Daily {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let today = Utc::now().date_naive();
        if self.day != Some(today) {
            self.day = Some(today);
            let path = self.root.join(format!("{}.{today}", self.prefix));
            let keep: usize = std::env::var("RETAKEFORGE_LOG_KEEP_DAYS")
                .ok()
                .and_then(|s| s.parse().ok())
                .filter(|&n| n > 0)
                .unwrap_or(14);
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

pub fn start(root: PathBuf, replay: bool) {
    let start = Instant::now();
    let (program, prefix) = if replay {
        ("replay", "replay.log")
    } else {
        ("studio", "retakeforge.log")
    };
    let filter_path = root.join("log-filter");
    let (filter, source) = if let Ok(filter) = EnvFilter::try_from_default_env() {
        (filter, "RUST_LOG")
    } else if let Some(text) = filter_path
        .is_file()
        .then(|| std::fs::read_to_string(filter_path).ok())
        .flatten()
    {
        (
            EnvFilter::new(
                text.lines()
                    .map(str::trim)
                    .find(|s| !s.is_empty() && !s.starts_with('#'))
                    .unwrap_or("info"),
            ),
            "log-filter",
        )
    } else {
        (EnvFilter::new("info"), "default")
    };
    let studio_filter = (!replay).then(|| match source {
        "log-filter" => format!("logs/log-filter → {filter}"),
        "RUST_LOG" => "RUST_LOG env".to_owned(),
        _ => "default (info)".to_owned(),
    });
    let run = getrandom::u64().unwrap_or_else(|_| Utc::now().timestamp_micros() as u64);
    let (writer, guard) = NonBlockingBuilder::default()
        .buffered_lines_limit(2048)
        .lossy(true)
        .finish(Daily {
            root,
            prefix,
            file: None,
            day: None,
            bytes: 0,
        });
    *WORKER.lock().unwrap() = Some((guard, writer.error_counter()));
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
    if let Some((_guard, counter)) = WORKER.lock().unwrap().take() {
        tracing::info!(name: "rf.end", reason, dropped=counter.dropped_lines());
    }
}

// A Save ID can be a persistent file identifier. Give it a different alias per launch.
pub fn save_id(operation: &str) -> u64 {
    use std::hash::{BuildHasher, RandomState};
    static KEY: std::sync::LazyLock<RandomState> = std::sync::LazyLock::new(RandomState::new);
    KEY.hash_one(operation)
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

    #[tokio::test]
    async fn private_replay_file() {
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
            crate::commands::log_frontend(level.into(), text.clone(), None, Some(text.clone()))
                .await
                .unwrap();
        }
        crate::commands::log_frontend("fault".into(), "page_error".into(), Some(32), None)
            .await
            .unwrap();
        #[cfg(target_os = "linux")]
        {
            let code = crate::capture::supervisor::ffmpeg_code(
                format!("{text}: Permission denied").as_bytes(),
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
    fn blocked_disk_drops_instead_of_waiting() {
        struct Blocked(mpsc::Receiver<()>);
        impl Write for Blocked {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                let _ = self.0.recv_timeout(std::time::Duration::from_secs(2));
                Err(io::Error::other("full"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let (release, gate) = mpsc::channel();
        let (mut writer, _guard) = NonBlockingBuilder::default()
            .buffered_lines_limit(2)
            .lossy(true)
            .finish(Blocked(gate));
        let start = Instant::now();
        for _ in 0..1000 {
            writer.write_all(b"line").unwrap();
        }
        drop(release);
        assert!(start.elapsed().as_secs() < 1);
        assert!(writer.error_counter().dropped_lines() > 0);
    }
}
