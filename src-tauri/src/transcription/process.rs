//! Bounded child-process supervision for the transcription sidecar.
//!
//! Linux children receive their own process group. Every pipe is nonblocking and drained by the
//! supervising thread itself, so no unbounded writer or drain-thread join can escape a deadline.

use super::extraction::CancelToken;
use super::protocol::{LineAccumulator, ProtocolError, RESULT_FRAME_MAX_BYTES, STDERR_MAX_BYTES};
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, ExitStatus, Stdio};
use std::time::{Duration, Instant};
use thiserror::Error;

const IO_POLL: Duration = Duration::from_millis(2);
const DROP_REAP_BOUND: Duration = Duration::from_millis(250);
const READ_CHUNK: usize = 16 * 1024;
const MAX_STDOUT_TOTAL: usize = RESULT_FRAME_MAX_BYTES + 8 * 1024 * 1024;
const MAX_DRAIN_PER_TICK: usize = 256 * 1024;

#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct QualificationChildLifecycle {
    pub spawn_count: u64,
    pub pid: Option<u32>,
    pub reap_count: u64,
    pub stdout_eof: bool,
    pub stderr_eof: bool,
}

#[cfg(test)]
struct QualificationObserverRegistration {
    expected_program: std::path::PathBuf,
    state: std::sync::Arc<std::sync::Mutex<QualificationChildLifecycle>>,
}

#[cfg(test)]
static QUALIFICATION_OBSERVER: std::sync::Mutex<Option<QualificationObserverRegistration>> =
    std::sync::Mutex::new(None);

#[cfg(test)]
pub(crate) struct QualificationChildObserverGuard {
    state: std::sync::Arc<std::sync::Mutex<QualificationChildLifecycle>>,
}

#[cfg(test)]
impl QualificationChildObserverGuard {
    pub fn snapshot(&self) -> Result<QualificationChildLifecycle, String> {
        self.state
            .lock()
            .map(|state| state.clone())
            .map_err(|_| "qualification child observer state was poisoned".to_string())
    }
}

#[cfg(test)]
impl Drop for QualificationChildObserverGuard {
    fn drop(&mut self) {
        let Ok(mut slot) = QUALIFICATION_OBSERVER.lock() else {
            return;
        };
        if slot
            .as_ref()
            .is_some_and(|registration| std::sync::Arc::ptr_eq(&registration.state, &self.state))
        {
            *slot = None;
        }
    }
}

#[cfg(test)]
pub(crate) fn observe_qualification_child(
    expected_program: &Path,
) -> Result<QualificationChildObserverGuard, String> {
    let state = std::sync::Arc::new(std::sync::Mutex::new(QualificationChildLifecycle::default()));
    let mut slot = QUALIFICATION_OBSERVER
        .lock()
        .map_err(|_| "qualification child observer registry was poisoned".to_string())?;
    if slot.is_some() {
        return Err("a qualification child observer is already armed".to_string());
    }
    *slot = Some(QualificationObserverRegistration {
        expected_program: expected_program.to_path_buf(),
        state: std::sync::Arc::clone(&state),
    });
    Ok(QualificationChildObserverGuard { state })
}

#[cfg(test)]
fn qualification_child_spawned(program: &Path, pid: u32) -> bool {
    let Ok(slot) = QUALIFICATION_OBSERVER.lock() else {
        return false;
    };
    let Some(registration) = slot.as_ref() else {
        return false;
    };
    if registration.expected_program != program {
        return false;
    }
    let Ok(mut state) = registration.state.lock() else {
        return false;
    };
    state.spawn_count = state.spawn_count.saturating_add(1);
    if state.pid.is_none() {
        state.pid = Some(pid);
    }
    true
}

#[cfg(test)]
fn qualification_child_reaped(pid: u32) {
    let Ok(slot) = QUALIFICATION_OBSERVER.lock() else {
        return;
    };
    let Some(registration) = slot.as_ref() else {
        return;
    };
    let Ok(mut state) = registration.state.lock() else {
        return;
    };
    if state.pid == Some(pid) {
        state.reap_count = state.reap_count.saturating_add(1);
    }
}

#[cfg(test)]
fn qualification_child_pipes_eof(pid: u32, stdout_eof: bool, stderr_eof: bool) {
    let Ok(slot) = QUALIFICATION_OBSERVER.lock() else {
        return;
    };
    let Some(registration) = slot.as_ref() else {
        return;
    };
    let Ok(mut state) = registration.state.lock() else {
        return;
    };
    if state.pid == Some(pid) {
        state.stdout_eof = stdout_eof;
        state.stderr_eof = stderr_eof;
    }
}

#[derive(Debug, Error)]
pub enum ProcessError {
    #[error("sidecar spawn failed: {0}")]
    Spawn(#[source] std::io::Error),
    #[error("sidecar pipe I/O failed: {0}")]
    Io(#[source] std::io::Error),
    #[error("sidecar request/control write did not complete before its deadline")]
    WriteTimeout,
    #[error("sidecar request/control write was cancelled")]
    WriteCancelled,
    #[error("sidecar stdout exceeded its total bounded budget")]
    StdoutFlood,
    #[error(transparent)]
    Protocol(#[from] ProtocolError),
    #[error("sidecar did not reap within the cleanup bound")]
    ReapTimeout,
}

pub struct SupervisedChild {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout: Option<ChildStdout>,
    stderr: Option<ChildStderr>,
    stdout_lines: LineAccumulator,
    stdout_total: usize,
    stdout_eof: bool,
    stderr_eof: bool,
    stderr_retained: Vec<u8>,
    process_group: Option<i32>,
    reaped: bool,
    #[cfg(test)]
    qualification_observed: bool,
    #[cfg(test)]
    qualification_eof_reported: bool,
}

impl SupervisedChild {
    pub fn spawn(program: &Path, args: &[String]) -> Result<Self, ProcessError> {
        let mut command = retakeforge::host_command::host_command(program);
        command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            // SAFETY: `setpgid(0, 0)` is async-signal-safe and performs no allocation. The closure
            // does only this syscall before exec.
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

        let mut child = command.spawn().map_err(ProcessError::Spawn)?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");
        set_nonblocking(&stdin)?;
        set_nonblocking(&stdout)?;
        set_nonblocking(&stderr)?;
        let process_group = if cfg!(unix) {
            i32::try_from(child.id()).ok()
        } else {
            None
        };
        #[cfg(test)]
        let qualification_observed = qualification_child_spawned(program, child.id());
        Ok(Self {
            child,
            stdin: Some(stdin),
            stdout: Some(stdout),
            stderr: Some(stderr),
            stdout_lines: LineAccumulator::new(RESULT_FRAME_MAX_BYTES),
            stdout_total: 0,
            stdout_eof: false,
            stderr_eof: false,
            stderr_retained: Vec::with_capacity(STDERR_MAX_BYTES.min(8 * 1024)),
            process_group,
            reaped: false,
            #[cfg(test)]
            qualification_observed,
            #[cfg(test)]
            qualification_eof_reported: false,
        })
    }

    pub fn id(&self) -> u32 {
        self.child.id()
    }

    /// Write one already-bounded frame without ever entering a blocking write or flush. `cancel`
    /// is used for infer requests. A best-effort cancel frame passes `None`, because its own short
    /// deadline, not the already-tripped cancellation token, governs the attempt.
    pub fn write_frame_bounded(
        &mut self,
        frame: &[u8],
        deadline: Instant,
        cancel: Option<&CancelToken>,
    ) -> Result<(), ProcessError> {
        let mut offset = 0;
        while offset < frame.len() {
            if cancel.is_some_and(CancelToken::is_cancelled) {
                return Err(ProcessError::WriteCancelled);
            }
            if Instant::now() >= deadline {
                return Err(ProcessError::WriteTimeout);
            }
            let Some(stdin) = self.stdin.as_mut() else {
                return Err(ProcessError::Io(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "sidecar stdin is closed",
                )));
            };
            match stdin.write(&frame[offset..]) {
                Ok(0) => {
                    return Err(ProcessError::Io(std::io::Error::new(
                        std::io::ErrorKind::WriteZero,
                        "sidecar stdin accepted zero bytes",
                    )))
                }
                Ok(written) => offset += written,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(IO_POLL)
                }
                Err(error) => return Err(ProcessError::Io(error)),
            }
        }
        // A pipe flush is normally a no-op, but it is still attempted only while nonblocking and
        // inside the same deadline.
        loop {
            if Instant::now() >= deadline {
                return Err(ProcessError::WriteTimeout);
            }
            match self.stdin.as_mut().expect("stdin present").flush() {
                Ok(()) => return Ok(()),
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(IO_POLL)
                }
                Err(error) => return Err(ProcessError::Io(error)),
            }
        }
    }

    pub fn close_stdin(&mut self) {
        self.stdin.take();
    }

    /// Drain a bounded amount from both pipes and return complete stdout lines. Calling this in the
    /// supervision loop prevents a flood on either descriptor from blocking the child or starving
    /// cancellation checks.
    pub fn poll_io(&mut self) -> Result<Vec<Vec<u8>>, ProcessError> {
        let mut lines = Vec::new();
        let mut budget = MAX_DRAIN_PER_TICK;
        while budget > 0 && !self.stdout_eof {
            let mut buf = [0u8; READ_CHUNK];
            let read = match self
                .stdout
                .as_mut()
                .expect("stdout until EOF")
                .read(&mut buf)
            {
                Ok(0) => {
                    self.stdout_eof = true;
                    self.stdout.take();
                    break;
                }
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(ProcessError::Io(error)),
            };
            self.stdout_total = self
                .stdout_total
                .checked_add(read)
                .ok_or(ProcessError::StdoutFlood)?;
            if self.stdout_total > MAX_STDOUT_TOTAL {
                return Err(ProcessError::StdoutFlood);
            }
            lines.extend(self.stdout_lines.feed(&buf[..read])?);
            budget = budget.saturating_sub(read);
        }

        let mut err_budget = MAX_DRAIN_PER_TICK;
        while err_budget > 0 && !self.stderr_eof {
            let mut buf = [0u8; READ_CHUNK];
            let read = match self
                .stderr
                .as_mut()
                .expect("stderr until EOF")
                .read(&mut buf)
            {
                Ok(0) => {
                    self.stderr_eof = true;
                    self.stderr.take();
                    break;
                }
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(ProcessError::Io(error)),
            };
            if self.stderr_retained.len() < STDERR_MAX_BYTES {
                let retain = (STDERR_MAX_BYTES - self.stderr_retained.len()).min(read);
                self.stderr_retained.extend_from_slice(&buf[..retain]);
            }
            err_budget = err_budget.saturating_sub(read);
        }
        Ok(lines)
    }

    /// Continue draining after stdout parsing has already failed. Cleanup must still reap the child
    /// and prove both pipe EOFs; protocol-invalid bytes are discarded only after the first typed
    /// parser error has been retained.
    fn poll_raw_for_cleanup(&mut self) -> Result<(), ProcessError> {
        let mut out_budget = MAX_DRAIN_PER_TICK;
        while out_budget > 0 && !self.stdout_eof {
            let mut buf = [0u8; READ_CHUNK];
            let read = match self
                .stdout
                .as_mut()
                .expect("stdout until EOF")
                .read(&mut buf)
            {
                Ok(0) => {
                    self.stdout_eof = true;
                    self.stdout.take();
                    break;
                }
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(ProcessError::Io(error)),
            };
            self.stdout_total = self.stdout_total.saturating_add(read);
            out_budget = out_budget.saturating_sub(read);
        }

        let mut err_budget = MAX_DRAIN_PER_TICK;
        while err_budget > 0 && !self.stderr_eof {
            let mut buf = [0u8; READ_CHUNK];
            let read = match self
                .stderr
                .as_mut()
                .expect("stderr until EOF")
                .read(&mut buf)
            {
                Ok(0) => {
                    self.stderr_eof = true;
                    self.stderr.take();
                    break;
                }
                Ok(read) => read,
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(error) => return Err(ProcessError::Io(error)),
            };
            if self.stderr_retained.len() < STDERR_MAX_BYTES {
                let retain = (STDERR_MAX_BYTES - self.stderr_retained.len()).min(read);
                self.stderr_retained.extend_from_slice(&buf[..retain]);
            }
            err_budget = err_budget.saturating_sub(read);
        }
        Ok(())
    }

    fn poll_for_cleanup(
        &mut self,
        discard_stdout: &mut bool,
        first_error: &mut Option<ProcessError>,
    ) -> Vec<Vec<u8>> {
        if !*discard_stdout {
            match self.poll_io() {
                Ok(lines) => return lines,
                Err(error) => {
                    *first_error = Some(error);
                    *discard_stdout = true;
                }
            }
        }
        if let Err(error) = self.poll_raw_for_cleanup() {
            if first_error.is_none() {
                *first_error = Some(error);
            }
        }
        Vec::new()
    }

    pub fn pipes_eof(&self) -> bool {
        self.stdout_eof && self.stderr_eof
    }

    pub fn finish_stdout(&self) -> Result<(), ProcessError> {
        self.stdout_lines.finish().map_err(ProcessError::Protocol)
    }

    pub fn stderr_summary(&self) -> String {
        String::from_utf8_lossy(&self.stderr_retained).into_owned()
    }

    pub fn try_wait(&mut self) -> Result<Option<ExitStatus>, ProcessError> {
        let status = self.child.try_wait().map_err(ProcessError::Io)?;
        if status.is_some() && !self.reaped {
            self.reaped = true;
            #[cfg(test)]
            if self.qualification_observed {
                qualification_child_reaped(self.child.id());
            }
        }
        Ok(status)
    }

    #[cfg(test)]
    fn record_qualification_eof(&mut self) {
        if self.qualification_observed && !self.qualification_eof_reported && self.pipes_eof() {
            qualification_child_pipes_eof(self.child.id(), self.stdout_eof, self.stderr_eof);
            self.qualification_eof_reported = true;
        }
    }

    /// Kill the entire process group first, then poll wait and both pipes until the bound. This also
    /// closes descriptors retained by descendants. A protocol-invalid stdout stream is remembered,
    /// but cannot short-circuit reap or EOF proof. There is no drain thread to join.
    pub fn kill_and_reap(&mut self, deadline: Instant) -> Result<ExitStatus, ProcessError> {
        self.close_stdin();
        self.kill_group();
        let mut status = None;
        let mut first_error = None;
        let mut discard_stdout = false;

        loop {
            let _ = self.poll_for_cleanup(&mut discard_stdout, &mut first_error);
            if status.is_none() {
                match self.try_wait() {
                    Ok(Some(reaped)) => {
                        status = Some(reaped);
                        // A child can exit after spawning a descriptor-holding descendant. Kill the
                        // group once more and keep draining until both inherited pipes reach EOF.
                        self.kill_group();
                    }
                    Ok(None) => {}
                    Err(error) if first_error.is_none() => first_error = Some(error),
                    Err(_) => {}
                }
            }

            if let Some(status) = status {
                if self.pipes_eof() {
                    if first_error.is_none() {
                        if let Err(error) = self.finish_stdout() {
                            first_error = Some(error);
                        }
                    }
                    #[cfg(test)]
                    self.record_qualification_eof();
                    return first_error.map_or(Ok(status), Err);
                }
            }
            if Instant::now() >= deadline {
                return Err(ProcessError::ReapTimeout);
            }
            std::thread::sleep(IO_POLL);
        }
    }

    /// After a clean child exit, terminate any process-group descendants and drain to EOF to prove
    /// no duplicate terminal/output followed. The caller parses every returned line. Parser failure
    /// is returned only after EOF has been proved.
    pub fn drain_after_exit(&mut self, deadline: Instant) -> Result<Vec<Vec<u8>>, ProcessError> {
        self.kill_group();
        let mut lines = Vec::new();
        let mut first_error = None;
        let mut discard_stdout = false;
        while !self.pipes_eof() {
            lines.extend(self.poll_for_cleanup(&mut discard_stdout, &mut first_error));
            if Instant::now() >= deadline {
                return Err(ProcessError::ReapTimeout);
            }
            std::thread::sleep(IO_POLL);
        }
        if first_error.is_none() {
            if let Err(error) = self.finish_stdout() {
                first_error = Some(error);
            }
        }
        #[cfg(test)]
        self.record_qualification_eof();
        first_error.map_or(Ok(lines), Err)
    }

    fn kill_group(&mut self) {
        #[cfg(unix)]
        if let Some(group) = self.process_group {
            // SAFETY: negative pid addresses the child-owned process group. ESRCH means it is gone.
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
        let _ = self.child.kill();
    }
}

impl Drop for SupervisedChild {
    fn drop(&mut self) {
        if self.reaped {
            return;
        }
        let _ = self.kill_and_reap(Instant::now() + DROP_REAP_BOUND);
    }
}

#[cfg(unix)]
fn set_nonblocking<T: std::os::fd::AsRawFd>(io: &T) -> Result<(), ProcessError> {
    let fd = io.as_raw_fd();
    // SAFETY: fcntl observes and updates flags on an owned, live descriptor.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 {
        return Err(ProcessError::Io(std::io::Error::last_os_error()));
    }
    if unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(ProcessError::Io(std::io::Error::last_os_error()));
    }
    Ok(())
}

#[cfg(not(unix))]
fn set_nonblocking<T>(_io: &T) -> Result<(), ProcessError> {
    Err(ProcessError::Spawn(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "bounded sidecar supervision is not built on this target",
    )))
}

/// Testable nonblocking writer primitive for an arbitrary descriptor. It proves a full pipe cannot
/// delay the caller past the write deadline.
#[cfg(unix)]
pub(crate) fn write_fd_bounded(
    fd: std::os::fd::RawFd,
    bytes: &[u8],
    deadline: Instant,
) -> Result<(), ProcessError> {
    let mut offset = 0;
    while offset < bytes.len() {
        if Instant::now() >= deadline {
            return Err(ProcessError::WriteTimeout);
        }
        // SAFETY: caller owns a live descriptor for the duration of this function.
        let written = unsafe {
            libc::write(
                fd,
                bytes[offset..].as_ptr().cast(),
                bytes.len().saturating_sub(offset),
            )
        };
        if written > 0 {
            offset += written as usize;
        } else if written == 0 {
            return Err(ProcessError::Io(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "descriptor accepted zero bytes",
            )));
        } else {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::WouldBlock {
                std::thread::sleep(IO_POLL);
            } else {
                return Err(ProcessError::Io(error));
            }
        }
    }
    Ok(())
}

pub fn sleep_poll() {
    std::thread::sleep(IO_POLL);
}

#[cfg(all(test, unix))]
pub(super) mod script_fixture {
    use super::*;
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    /// Open the writable descriptor only in a separate, single-threaded process. Otherwise
    /// another test can fork during fs::write and briefly keep the script open for writing
    /// even after our close, causing ETXTBSY on exec. Pass the body as data, not shell code.
    pub fn write_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        let status = Command::new("/bin/sh")
            .args([
                "-c",
                r#"umask 077; printf '%s\n' "$1" > "$2""#,
                "write-script",
            ])
            .arg(format!("#!/bin/sh\n{body}"))
            .arg(path)
            .status()
            .unwrap();
        assert!(status.success(), "failed to write {}", path.display());
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    // Only the new session leader publishes. The mock must not finish the protocol before
    // the descendant has escaped the supervised group and inherited the output pipes.
    pub const START: &str = r#"
pidfile="${0%/*}/escaped/pid"
setsid sh -ec '
    cat "/proc/$$/stat" > "$1.tmp"
    mv "$1.tmp" "$1"
    # Drop revokes this file even on hosts without pidfd support. Keep a
    # finite lifetime in case the test runner itself is killed.
    remaining=600
    while [ -f "$1" ] && [ "$remaining" -gt 0 ]; do
        sleep 0.05
        remaining=$((remaining - 1))
    done
' sh "$pidfile" &
tries=500
while [ ! -s "$pidfile" ]; do
    [ "$tries" -gt 0 ] || exit 1
    tries=$((tries - 1))
    sleep 0.01
done
"#;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    struct Leader {
        pid: i32,
        started: u64,
    }

    impl Leader {
        // /proc/<pid>/stat fields 1, 5, 6 and 22. The parenthesized command may
        // contain spaces or closing parentheses, so parse from the last closing parenthesis.
        fn read(path: &Path) -> Option<Self> {
            let stat = fs::read_to_string(path).ok()?;
            let pid = stat.split_once(' ')?.0.parse::<i32>().ok()?;
            let mut fields = stat.rsplit_once(") ")?.1.split_whitespace();
            let state = fields.next()?;
            let group = fields.nth(1)?.parse::<i32>().ok()?;
            let session = fields.next()?.parse::<i32>().ok()?;
            let started = fields.nth(15)?.parse().ok()?;
            (pid > 1 && group == pid && session == pid && !matches!(state, "Z" | "X"))
                .then_some(Self { pid, started })
        }

        fn is_current(self) -> bool {
            Self::read(Path::new(&format!("/proc/{}/stat", self.pid))) == Some(self)
        }
    }

    pub struct EscapedGroup {
        dir: PathBuf,
    }

    impl EscapedGroup {
        pub fn new(dir: &Path) -> Self {
            let dir = dir.join("escaped");
            fs::create_dir(&dir).unwrap();
            Self { dir }
        }

        pub fn wait_ready(&self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Some(leader) = Leader::read(&self.dir.join("pid")) {
                    assert!(
                        leader.is_current(),
                        "expected the published live session leader"
                    );
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "no valid escaped leader in {:?}",
                    self.dir
                );
                sleep_poll();
            }
        }
    }

    impl Drop for EscapedGroup {
        fn drop(&mut self) {
            // Renaming revokes the live marker and prevents publication after an early
            // panic (the late mv fails under sh -e). Never signal a numeric PID.
            if fs::rename(&self.dir, self.dir.with_file_name("closed")).is_err() {
                let _ = fs::remove_file(self.dir.join("pid"));
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::script_fixture::{write_script, EscapedGroup, START};
    use super::*;
    use std::fs;
    use std::os::unix::io::{FromRawFd, OwnedFd};
    use std::sync::atomic::{AtomicU64, Ordering};

    static NONCE: AtomicU64 = AtomicU64::new(1);

    struct TempScript {
        dir: std::path::PathBuf,
        path: std::path::PathBuf,
    }

    impl TempScript {
        fn new(body: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "rf-b4-process-{}-{}",
                std::process::id(),
                NONCE.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&dir).unwrap();
            let path = dir.join("mock.sh");
            write_script(&path, &format!("set -eu\n{body}"));
            Self { dir, path }
        }
    }

    impl Drop for TempScript {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[cfg(target_os = "linux")] // macOS has no pipe2.
    #[test]
    fn full_nonblocking_pipe_obeys_write_deadline() {
        let mut fds = [0; 2];
        // SAFETY: valid storage for two descriptors.
        assert_eq!(
            unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_NONBLOCK | libc::O_CLOEXEC) },
            0
        );
        // SAFETY: each descriptor is newly owned by this test.
        let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
        let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
        let fill = [0u8; 4096];
        loop {
            // SAFETY: live descriptor and buffer.
            let n = unsafe { libc::write(fds[1], fill.as_ptr().cast(), fill.len()) };
            if n < 0 {
                assert_eq!(
                    std::io::Error::last_os_error().kind(),
                    std::io::ErrorKind::WouldBlock
                );
                break;
            }
        }
        let start = Instant::now();
        let result = write_fd_bounded(
            std::os::fd::AsRawFd::as_raw_fd(&write_fd),
            b"cancel\n",
            start + Duration::from_millis(25),
        );
        assert!(matches!(result, Err(ProcessError::WriteTimeout)));
        assert!((Duration::from_millis(25)..Duration::from_millis(250)).contains(&start.elapsed()));
        drop(read_fd);
    }

    #[test]
    fn silence_cancel_kills_group_and_reaps_without_pipe_threads() {
        let script = TempScript::new("sleep 30");
        let mut child = SupervisedChild::spawn(&script.path, &[]).unwrap();
        let pid = child.id();
        let start = Instant::now();
        child.kill_and_reap(start + Duration::from_secs(1)).unwrap();
        assert!(start.elapsed() < Duration::from_secs(1));
        assert!(child.pipes_eof(), "cleanup success requires pipe EOF");
        // SAFETY: signal 0 only probes process existence.
        assert_ne!(unsafe { libc::kill(pid as i32, 0) }, 0);
    }

    #[cfg(target_os = "linux")] // Requires procfs session identity.
    #[test]
    fn escaped_descriptor_holder_makes_cleanup_fail_until_pipe_eof() {
        let script = TempScript::new(START);
        let escaped = EscapedGroup::new(&script.dir);
        let mut child = SupervisedChild::spawn(&script.path, &[]).unwrap();
        escaped.wait_ready();

        let result = child.kill_and_reap(Instant::now() + Duration::from_millis(50));
        drop(escaped);
        let eof_deadline = Instant::now() + Duration::from_secs(5);
        while !child.pipes_eof() && Instant::now() < eof_deadline {
            child.poll_io().unwrap();
            sleep_poll();
        }

        assert!(matches!(result, Err(ProcessError::ReapTimeout)));
        assert!(child.pipes_eof());
    }

    #[test]
    fn stdout_and_stderr_flood_is_bounded_and_cancellable() {
        // One writer floods both pipes in bulk without newlines. Tiny shell writes would
        // turn the refusal deadline into a benchmark of /bin/sh under parallel test load.
        let script = TempScript::new("exec tee /dev/stderr < /dev/zero");
        let mut child = SupervisedChild::spawn(&script.path, &[]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut saw_bound = false;
        while Instant::now() < deadline {
            let before = child.stdout_total;
            match child.poll_io() {
                Err(ProcessError::Protocol(ProtocolError::FrameTooLarge { .. }))
                | Err(ProcessError::StdoutFlood) => {
                    saw_bound = true;
                    break;
                }
                Err(error) => panic!("unexpected {error}"),
                // No complete lines are expected, even when we drained a full pipe.
                Ok(_) if child.stdout_total == before => sleep_poll(),
                Ok(_) => {}
            }
        }
        assert!(
            saw_bound,
            "flood must hit a bounded refusal (read {} stdout bytes)",
            child.stdout_total
        );
        assert_eq!(child.stderr_retained.len(), STDERR_MAX_BYTES);
        let cleanup = child.kill_and_reap(Instant::now() + Duration::from_secs(1));
        assert!(
            matches!(
                cleanup,
                Err(ProcessError::Protocol(
                    ProtocolError::TruncatedLine | ProtocolError::FrameTooLarge { .. }
                )) | Err(ProcessError::StdoutFlood)
            ),
            "cleanup must preserve a typed bounded-output failure after reap and EOF: {cleanup:?}"
        );
        assert!(
            child.reaped,
            "cleanup failure must still reap the direct child"
        );
        assert!(child.pipes_eof());
    }

    #[test]
    fn clean_exit_with_descriptor_holding_descendant_is_group_cleaned() {
        let script = TempScript::new("(sleep 30) & printf '{}\\n'");
        let mut child = SupervisedChild::spawn(&script.path, &[]).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut status = None;
        while Instant::now() < deadline {
            let _ = child.poll_io().unwrap();
            if let Some(s) = child.try_wait().unwrap() {
                status = Some(s);
                break;
            }
            sleep_poll();
        }
        assert!(status.unwrap().success());
        child
            .drain_after_exit(Instant::now() + Duration::from_secs(1))
            .unwrap();
        assert!(child.pipes_eof());
    }
}
