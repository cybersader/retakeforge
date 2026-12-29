//! Ends a running export when the app quits, so that it leaves no unfinished files behind.

use std::io::{self, Read};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::{Duration, Instant};

const POLL: Duration = Duration::from_millis(20);

pub struct Exports {
    stop: AtomicBool,
    running: AtomicUsize,
}

/// All exports of this app.
pub static EXPORTS: Exports = Exports::new();

/// Held while an export runs and cleans up.
pub struct Running<'a>(&'a Exports);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, SeqCst);
    }
}

impl Exports {
    const fn new() -> Self {
        Self {
            stop: AtomicBool::new(false),
            running: AtomicUsize::new(0),
        }
    }

    pub fn begin(&self) -> Running<'_> {
        self.running.fetch_add(1, SeqCst);
        Running(self)
    }

    /// The app quits: running exports end as soon as they notice, and no new one gets far.
    pub fn stop(&self) {
        self.stop.store(true, SeqCst);
    }

    pub fn stopped(&self) -> bool {
        self.stop.load(SeqCst)
    }

    /// Waits until every export has removed its files. Returns whether that happened in time.
    pub fn wait(&self, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        while self.running.load(SeqCst) > 0 {
            if Instant::now() > until {
                return false;
            }
            std::thread::sleep(POLL);
        }
        true
    }

    pub fn check(&self) -> io::Result<()> {
        if self.stopped() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "the app is closing",
            ));
        }
        Ok(())
    }

    /// `Command::output`, but the program is ended when the app quits.
    pub fn output(&self, command: &mut Command) -> io::Result<Output> {
        self.check()?;
        let mut child = command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        // Read at once, or a program that says a lot would wait for ever.
        fn collect(pipe: Option<impl Read + Send + 'static>) -> impl FnOnce() -> Vec<u8> {
            let reader = std::thread::spawn(move || {
                let mut bytes = Vec::new();
                if let Some(mut pipe) = pipe {
                    let _ = pipe.read_to_end(&mut bytes);
                }
                bytes
            });
            move || reader.join().unwrap_or_default()
        }
        let stdout = collect(child.stdout.take());
        let stderr = collect(child.stderr.take());
        let status = loop {
            if let Some(status) = child.try_wait()? {
                break status;
            }
            if let Err(error) = self.check() {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            std::thread::sleep(POLL);
        };
        Ok(Output {
            status,
            stdout: stdout(),
            stderr: stderr(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quitting_waits_for_an_export_but_not_for_ever() {
        let exports = Exports::new();
        assert!(exports.wait(Duration::ZERO));
        let running = exports.begin();
        assert!(!exports.wait(Duration::from_millis(50)));
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !exports.stopped() {
                    std::thread::sleep(POLL);
                }
                drop(running);
            });
            exports.stop();
            assert!(exports.wait(Duration::from_secs(10)));
        });
        assert!(exports.check().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_program_ends_with_the_app_and_its_words_are_kept_otherwise() {
        let exports = Exports::new();
        // More than a pipe holds.
        let said = exports
            .output(
                Command::new("sh").args(["-c", "yes word | head -c 300000; echo no >&2; exit 3"]),
            )
            .unwrap();
        assert_eq!(
            (said.stdout.len(), said.stderr.as_slice()),
            (300_000, &b"no\n"[..])
        );
        assert_eq!(said.status.code(), Some(3));

        let started = Instant::now();
        std::thread::scope(|scope| {
            let slow = scope.spawn(|| exports.output(Command::new("sleep").arg("60")));
            std::thread::sleep(Duration::from_millis(100));
            exports.stop();
            let error = slow.join().unwrap().unwrap_err();
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        });
        assert!(started.elapsed() < Duration::from_secs(30));
    }
}
