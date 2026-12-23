//! Local, allowlisted crash metadata. Panic payloads and backtraces never enter this module's
//! record format. The previous hook still owns stderr diagnostics, separately from this file.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once, OnceLock, Weak};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::schema::{DiagCategory, DiagEvent, DiagEventKind, DiagOutcome, LauncherKind};
use super::DiagRecorder;

const SCHEMA: &str = "retakeforge.crash.v1";
const MAX_BYTES: usize = 4096;
const CRASH_FILE: &str = "last-crash.json";
const TEMP_FILE: &str = "last-crash.json.tmp";
static INSTALL: Once = Once::new();
static CONTEXT: OnceLock<Arc<CrashContext>> = OnceLock::new();

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum CrashLauncher {
    Studio,
    Replay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum ThreadRole {
    Main,
    TokioWorker,
    Diag,
    Other,
}

/// Fields are private so callers cannot insert arbitrary strings into a crash record.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CrashRecord {
    schema: String,
    app_version: String,
    launcher: CrashLauncher,
    os: String,
    arch: String,
    recorded_at_unix_ms: u64,
    uptime_ms: u64,
    source_file: String,
    source_line: Option<u32>,
    source_col: Option<u32>,
    thread_role: ThreadRole,
}

impl CrashRecord {
    // Deliberately accepts location metadata only, never the panic payload.
    fn capture(
        launcher: CrashLauncher,
        started: Instant,
        location: Option<(&str, u32, u32)>,
        thread_name: Option<&str>,
    ) -> Self {
        Self {
            schema: SCHEMA.to_owned(),
            app_version: env!("CARGO_PKG_VERSION").to_owned(),
            launcher,
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            recorded_at_unix_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis()
                .min(u64::MAX as u128) as u64,
            uptime_ms: started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            source_file: sanitize_source_file(location.map(|l| l.0).unwrap_or("")),
            source_line: location.map(|l| l.1),
            source_col: location.map(|l| l.2),
            thread_role: thread_role(thread_name),
        }
    }

    fn valid(&self) -> bool {
        self.schema == SCHEMA
            && !self.app_version.is_empty()
            && self.app_version.len() <= 64
            && self
                .app_version
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c))
            && self.os == std::env::consts::OS
            && self.arch == std::env::consts::ARCH
            && (self.source_file == "external"
                || self.source_file == sanitize_source_file(&self.source_file))
    }
}

fn sanitize_source_file(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let relative = ["src-tauri/src/", "src/"].iter().find_map(|marker| {
        normalized.match_indices(marker).find_map(|(i, _)| {
            (i == 0 || normalized.as_bytes().get(i - 1) == Some(&b'/')).then_some(&normalized[i..])
        })
    });
    let Some(relative) = relative else {
        return "external".to_owned();
    };
    // Reject traversal, drive prefixes, Unicode and controls rather than guessing at redaction.
    if relative
        .split('/')
        .any(|part| part.is_empty() || part == "." || part == "..")
        || !relative
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"/_-.".contains(&c))
    {
        return "external".to_owned();
    }
    relative[..relative.len().min(96)]
        .trim_end_matches(['/', '.'])
        .to_owned()
}

fn thread_role(name: Option<&str>) -> ThreadRole {
    match name {
        Some("main") => ThreadRole::Main,
        Some("tokio-runtime-worker") => ThreadRole::TokioWorker,
        Some("rf-diag-drain") => ThreadRole::Diag,
        _ => ThreadRole::Other,
    }
}

struct CrashContext {
    dir: PathBuf,
    launcher: CrashLauncher,
    started: Instant,
    recorder: OnceLock<Weak<super::SharedState>>,
    writing: AtomicBool,
}

impl CrashContext {
    fn record(&self, info: &PanicHookInfo<'_>) {
        // No locks or arbitrary callbacks here. In particular, do not format `info` or its payload.
        if let Some(recorder) = self.recorder.get().and_then(Weak::upgrade) {
            recorder.record(
                DiagEvent::new(DiagCategory::DiagMeta, DiagEventKind::PanicRecorded)
                    .with_outcome(DiagOutcome::Error),
            );
        }
        if self.writing.swap(true, Ordering::Acquire) {
            return;
        }
        let thread = std::thread::current();
        let record = CrashRecord::capture(
            self.launcher,
            self.started,
            info.location().map(|l| (l.file(), l.line(), l.column())),
            thread.name(),
        );
        let _ = write_last_crash(&self.dir, &record);
        self.writing.store(false, Ordering::Release);
    }
}

/// Install before either launcher initializes Tauri. Repeated calls leave the first hook intact.
/// Only the previous hook may emit developer text to stderr; it is never copied into diagnostics.
pub fn install(dir: PathBuf, launcher: LauncherKind) {
    INSTALL.call_once(|| {
        let context = Arc::new(CrashContext {
            dir,
            launcher: if launcher == LauncherKind::Replay {
                CrashLauncher::Replay
            } else {
                CrashLauncher::Studio
            },
            started: Instant::now(),
            recorder: OnceLock::new(),
            writing: AtomicBool::new(false),
        });
        let _ = CONTEXT.set(Arc::clone(&context));
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            context.record(info);
            previous(info);
        }));
    });
}

/// Attach after AppState creates its recorder, without keeping the recorder alive on shutdown.
pub fn attach_recorder(recorder: &Arc<DiagRecorder>) {
    if let Some(context) = CONTEXT.get() {
        let _ = context.recorder.set(Arc::downgrade(&recorder.shared));
    }
}

fn invalid_record() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid crash record")
}

fn write_last_crash(dir: &Path, record: &CrashRecord) -> io::Result<()> {
    if !record.valid() {
        return Err(invalid_record());
    }
    let bytes = serde_json::to_vec(record).map_err(|_| invalid_record())?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid_record());
    }
    fs::create_dir_all(dir)?;
    let temp = dir.join(TEMP_FILE);
    let mut options = OpenOptions::new();
    // create_new refuses symlinks and concurrent writers. Never truncate an existing temp file.
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp)?;
    let result = (|| {
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, dir.join(CRASH_FILE))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Read bounded, validated metadata only. A missing record is not an error.
pub fn read_last_crash(dir: &Path) -> io::Result<Option<CrashRecord>> {
    let file = match fs::File::open(dir.join(CRASH_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut bytes = Vec::new();
    file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    if bytes.len() > MAX_BYTES {
        return Err(invalid_record());
    }
    let record: CrashRecord = serde_json::from_slice(&bytes).map_err(|_| invalid_record())?;
    if !record.valid() {
        return Err(invalid_record());
    }
    Ok(Some(record))
}

/// Clear both a completed record and any temporary record left by an interrupted write.
pub fn clear_last_crash(dir: &Path) -> io::Result<()> {
    for name in [CRASH_FILE, TEMP_FILE] {
        match fs::remove_file(dir.join(name)) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    fn sample() -> CrashRecord {
        CrashRecord::capture(
            CrashLauncher::Studio,
            Instant::now(),
            Some((
                "/home/alice/projects/retakeforge/src-tauri/src/delay/save.rs",
                7,
                9,
            )),
            Some("main"),
        )
    }

    #[test]
    fn source_paths_are_repo_relative_or_external() {
        for (path, expected) in [
            (
                "/home/alice/projects/retakeforge/src-tauri/src/delay/save.rs",
                "src-tauri/src/delay/save.rs",
            ),
            (
                r"C:\Users\Bob\repo\src-tauri\src\main.rs",
                "src-tauri/src/main.rs",
            ),
            ("/build/repo/src/main.rs", "src/main.rs"),
            ("/home/alice/.cargo/registry/foo.rs", "external"),
            (r"C:\Users\Bob\secret.rs", "external"),
            ("/home/alice/mysrc/private.rs", "external"),
            ("src/../../home/alice/secret.rs", "external"),
            ("src/USB Camera SN12345.rs", "external"),
            ("src/é.rs", "external"),
            ("", "external"),
        ] {
            assert_eq!(sanitize_source_file(path), expected);
        }
        let long = format!("src/{}.rs", "a".repeat(150));
        assert_eq!(sanitize_source_file(&long).len(), 96);
        assert!(sanitize_source_file(&long).is_ascii());
    }

    #[test]
    fn thread_names_are_strict_static_buckets() {
        for (name, expected) in [
            (Some("main"), ThreadRole::Main),
            (Some("tokio-runtime-worker"), ThreadRole::TokioWorker),
            (Some("rf-diag-drain"), ThreadRole::Diag),
            (
                Some("tokio-runtime-worker-USB Camera SN12345"),
                ThreadRole::Other,
            ),
            (Some("rf-diag-alice"), ThreadRole::Other),
            (Some("/home/alice/athlete-jane-doe.mp4"), ThreadRole::Other),
            (None, ThreadRole::Other),
        ] {
            assert_eq!(thread_role(name), expected);
        }
    }

    #[test]
    fn atomic_file_roundtrip_replace_permissions_and_clear() {
        let dir = TempDir::new().unwrap();
        let record = sample();
        assert_eq!(read_last_crash(dir.path()).unwrap(), None);
        write_last_crash(dir.path(), &record).unwrap();
        assert!(!dir.path().join(TEMP_FILE).exists());
        assert_eq!(read_last_crash(dir.path()).unwrap(), Some(record));
        let mut next = sample();
        next.launcher = CrashLauncher::Replay;
        write_last_crash(dir.path(), &next).unwrap();
        assert_eq!(read_last_crash(dir.path()).unwrap(), Some(next));
        assert!(fs::metadata(dir.path().join(CRASH_FILE)).unwrap().len() <= MAX_BYTES as u64);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.path().join(CRASH_FILE))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        fs::write(dir.path().join(TEMP_FILE), b"interrupted").unwrap();
        clear_last_crash(dir.path()).unwrap();
        clear_last_crash(dir.path()).unwrap();
        assert_eq!(read_last_crash(dir.path()).unwrap(), None);
        assert!(!dir.path().join(TEMP_FILE).exists());
    }

    #[test]
    fn io_failures_do_not_overwrite_records_or_follow_temp_symlinks() {
        let dir = TempDir::new().unwrap();
        write_last_crash(dir.path(), &sample()).unwrap();
        let before = fs::read(dir.path().join(CRASH_FILE)).unwrap();
        fs::write(dir.path().join(TEMP_FILE), b"existing").unwrap();
        assert!(write_last_crash(dir.path(), &sample()).is_err());
        assert_eq!(fs::read(dir.path().join(CRASH_FILE)).unwrap(), before);
        assert_eq!(fs::read(dir.path().join(TEMP_FILE)).unwrap(), b"existing");
        assert!(write_last_crash(&dir.path().join(CRASH_FILE), &sample()).is_err());
        #[cfg(unix)]
        {
            fs::remove_file(dir.path().join(TEMP_FILE)).unwrap();
            std::os::unix::fs::symlink(dir.path().join(CRASH_FILE), dir.path().join(TEMP_FILE))
                .unwrap();
            assert!(write_last_crash(dir.path(), &sample()).is_err());
            assert_eq!(fs::read(dir.path().join(CRASH_FILE)).unwrap(), before);
        }
    }

    #[test]
    fn reads_reject_oversized_untrusted_and_unknown_fields() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join(CRASH_FILE);
        fs::write(&path, vec![b' '; MAX_BYTES + 1]).unwrap();
        assert!(read_last_crash(dir.path()).is_err());
        for (key, value) in [
            ("source_file", "/home/alice/secret.rs"),
            ("thread_role", "USB Camera SN12345"),
            ("schema", "retakeforge.crash.v2"),
            ("message", "private payload"),
        ] {
            let mut json = serde_json::to_value(sample()).unwrap();
            json[key] = value.into();
            fs::write(&path, serde_json::to_vec(&json).unwrap()).unwrap();
            assert!(read_last_crash(dir.path()).is_err(), "accepted {key}");
        }
    }

    // Run hook installation in a subprocess so other tests' global panic behavior is untouched.
    #[test]
    fn hook_subprocess_entry() {
        let Some(dir) = std::env::var_os("RF_PANIC_TEST_DIR") else {
            return;
        };
        let dir = PathBuf::from(dir);
        let chained = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let calls = Arc::clone(&chained);
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            calls.fetch_add(1, Ordering::Relaxed);
            previous(info);
        }));
        install(dir.clone(), LauncherKind::Replay);
        install(dir.join("must-not-be-used"), LauncherKind::Studio);
        let recorder = DiagRecorder::start(LauncherKind::Replay);
        attach_recorder(&recorder);
        assert_eq!(Arc::strong_count(&recorder), 1);
        for message in ["/home/alice/athlete-jane-doe.mp4", "USB Camera SN12345"] {
            std::thread::Builder::new()
                .name(message.to_owned())
                .spawn(move || {
                    assert!(std::panic::catch_unwind(|| panic!("{message}")).is_err());
                })
                .unwrap()
                .join()
                .unwrap();
        }
        assert_eq!(chained.load(Ordering::Relaxed), 2);
        let record = read_last_crash(&dir).unwrap().unwrap();
        assert_eq!(record.launcher, CrashLauncher::Replay);
        assert_eq!(record.thread_role, ThreadRole::Other);
        assert_eq!(
            serde_json::to_value(&record)
                .unwrap()
                .as_object()
                .unwrap()
                .len(),
            11
        );
        let json = serde_json::to_string(&record).unwrap();
        let disk = fs::read_to_string(dir.join(CRASH_FILE)).unwrap();
        let snapshot = recorder.freeze().unwrap();
        assert_eq!(snapshot.rust_ndjson.matches("panic_recorded").count(), 2);
        for row in snapshot
            .rust_ndjson
            .lines()
            .filter(|row| row.contains("panic_recorded"))
        {
            let event: serde_json::Value = serde_json::from_str(row).unwrap();
            assert_eq!(event["lane"], "sticky");
            assert_eq!(event["outcome"], "error");
        }
        for canary in ["/home/alice", "athlete-jane-doe.mp4", "USB Camera SN12345"] {
            assert!(!json.contains(canary));
            assert!(!disk.contains(canary));
            assert!(!snapshot.rust_ndjson.contains(canary));
        }
        // An unusable log directory still chains, without a nested panic or blocked recorder lock.
        clear_last_crash(&dir).unwrap();
        fs::create_dir(dir.join(TEMP_FILE)).unwrap();
        assert!(std::panic::catch_unwind(|| panic!("private payload")).is_err());
        assert_eq!(chained.load(Ordering::Relaxed), 3);
        assert!(read_last_crash(&dir).unwrap().is_none());
        recorder.shutdown();
        drop(recorder);
        fs::remove_dir(dir.join(TEMP_FILE)).unwrap();
        assert!(std::panic::catch_unwind(|| panic!("private shutdown payload")).is_err());
        assert_eq!(chained.load(Ordering::Relaxed), 4);
        assert_eq!(
            read_last_crash(&dir).unwrap().unwrap().thread_role,
            thread_role(std::thread::current().name())
        );
    }

    #[test]
    fn real_hook_excludes_sensitive_payloads_and_chains_once() {
        let dir = TempDir::new().unwrap();
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "diag::panic::tests::hook_subprocess_entry",
                "--nocapture",
            ])
            .env("RF_PANIC_TEST_DIR", dir.path())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
