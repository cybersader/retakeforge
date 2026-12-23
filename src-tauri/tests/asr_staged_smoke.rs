#![cfg(all(
    feature = "native-transcription",
    target_os = "linux",
    target_arch = "x86_64",
    target_env = "gnu"
))]

use serde_json::Value;
use std::io::{BufRead, BufReader};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

struct KillOnDrop(std::process::Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        // Child remembers a successful wait, so both calls are harmless after the happy path.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn staged_target_suffixed_sidecar_emits_the_pinned_ready_handshake() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("binaries/retakeforge-asr-x86_64-unknown-linux-gnu");
    assert!(
        path.is_file(),
        "stage the guarded release sidecar first: {}",
        path.display()
    );

    let mut guard = KillOnDrop(
        Command::new(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("launch staged sidecar"),
    );
    let child = &mut guard.0;
    let stdout = child.stdout.take().expect("piped stdout");
    let (send, receive) = mpsc::sync_channel(1);
    let reader = std::thread::spawn(move || {
        let mut line = String::new();
        let result = BufReader::new(stdout).read_line(&mut line).map(|_| line);
        let _ = send.send(result);
    });

    let line = receive
        .recv_timeout(Duration::from_secs(5))
        .expect("staged sidecar ready deadline")
        .expect("read staged sidecar ready");
    let ready: Value = serde_json::from_str(line.trim_end()).expect("ready JSON");
    assert_eq!(ready["type"], "ready");
    assert_eq!(ready["protocolVersion"], 1);
    assert_eq!(ready["runtime"]["version"], "1.9.2");
    assert_eq!(
        ready["runtime"]["revision"],
        "306c88f4d1286aec1bf96e544632897886af5501"
    );
    assert_eq!(ready["build"]["target"], "x86_64-unknown-linux-gnu");

    child.kill().expect("kill handshake-only sidecar");
    let status = child.wait().expect("reap handshake-only sidecar");
    assert!(
        !status.success(),
        "handshake-only smoke deliberately terminates the child"
    );
    reader.join().expect("ready reader joins after child reap");
}
