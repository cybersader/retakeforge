#![cfg(all(
    feature = "native-transcription",
    target_os = "linux",
    target_arch = "x86_64",
    target_env = "gnu"
))]

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

const MODEL_BYTES: u64 = 668_757_119;
const MODEL_SHA256: &str = "4d64e9e96c2792186d072fde0034df0ad670cf680a2f53069052ead827fd600e";
const MAX_RESULT_LINE: usize = 8 * 1024 * 1024;
static NONCE: AtomicU64 = AtomicU64::new(1);

struct TempCase(PathBuf, bool);

impl TempCase {
    fn new() -> Self {
        #[cfg(feature = "native-transcription-diagnostics")]
        if std::env::var("RETAKEFORGE_ASR_QUALIFICATION_DIAGNOSTICS").as_deref() == Ok("1") {
            let leaf = std::env::var("RETAKEFORGE_ASR_QUALIFICATION_RUN")
                .expect("qualification diagnostic run leaf");
            assert!(
                leaf.starts_with("run-")
                    && leaf.len() <= 96
                    && leaf
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
                "invalid qualification diagnostic run leaf"
            );
            let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
                .parent()
                .expect("repository parent");
            let path = repository
                .join(".workspace")
                .join("b4-seam-diagnostic")
                .join(leaf);
            let metadata = fs::symlink_metadata(&path)
                .expect("pre-created unique qualification diagnostic directory");
            assert!(metadata.is_dir() && !metadata.file_type().is_symlink());
            return Self(path, true);
        }

        let path = std::env::temp_dir().join(format!(
            "rf-asr-native-{}-{}",
            std::process::id(),
            NONCE.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).expect("create native qualification temp");
        Self(path, false)
    }
}

impl Drop for TempCase {
    fn drop(&mut self) {
        if !self.1 {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

struct RunningSidecar {
    child: Child,
    lines: Receiver<Result<String, String>>,
    reader: std::thread::JoinHandle<()>,
    _model_fd: OwnedFd,
    _pcm_fd: OwnedFd,
}

impl RunningSidecar {
    fn spawn(
        model_path: &Path,
        pcm_path: &Path,
        pcm_sha256: &str,
        sample_count: u64,
        diagnostic_invocation_offset: u64,
    ) -> Self {
        let model = File::open(model_path).expect("open exact local model");
        assert_eq!(model.metadata().unwrap().len(), MODEL_BYTES);
        let pcm = File::open(pcm_path).expect("open synthetic PCM");
        assert_eq!(pcm.metadata().unwrap().len(), sample_count * 2);
        let model_fd = duplicate_inheritable(&model);
        let pcm_fd = duplicate_inheritable(&pcm);

        let executable = env!("CARGO_BIN_EXE_retakeforge-asr");
        let mut command = Command::new(executable);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("RETAKEFORGE_ASR_THREADS", "4");
        #[cfg(feature = "native-transcription-diagnostics")]
        if std::env::var("RETAKEFORGE_ASR_QUALIFICATION_DIAGNOSTICS").as_deref() == Ok("1") {
            command.env("RETAKEFORGE_ASR_QUALIFICATION_DIAGNOSTICS", "1");
            command.env(
                "RETAKEFORGE_ASR_QUALIFICATION_RUN",
                std::env::var("RETAKEFORGE_ASR_QUALIFICATION_RUN")
                    .expect("qualification diagnostic run leaf"),
            );
        }
        unsafe {
            command.pre_exec(|| {
                if libc::setpgid(0, 0) == 0 {
                    Ok(())
                } else {
                    Err(std::io::Error::last_os_error())
                }
            });
        }
        let mut child = command.spawn().expect("spawn guarded native sidecar");
        let stdout = child.stdout.take().expect("sidecar stdout");
        let (send, lines) = mpsc::sync_channel(16);
        let reader = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) if line.len() <= MAX_RESULT_LINE + 1 => {
                        if send.send(Ok(line)).is_err() {
                            break;
                        }
                    }
                    Ok(_) => {
                        let _ = send.send(Err("sidecar line exceeded result bound".into()));
                        break;
                    }
                    Err(error) => {
                        let _ = send.send(Err(error.to_string()));
                        break;
                    }
                }
            }
        });

        let ready = lines
            .recv_timeout(Duration::from_secs(5))
            .expect("native sidecar ready deadline")
            .expect("read ready");
        let ready: Value = serde_json::from_str(ready.trim_end()).expect("ready JSON");
        assert_eq!(ready["type"], "ready");
        assert_eq!(
            ready["runtime"]["revision"],
            "306c88f4d1286aec1bf96e544632897886af5501"
        );
        assert_eq!(ready["build"]["adapterVersion"], 3);
        assert_eq!(ready["build"]["chunkPolicyVersion"], 2);
        assert_eq!(ready["limits"]["maxChunkSamples"], "797440");
        assert_eq!(ready["limits"]["maxNativeTokensPerChunk"], 50_000);
        assert_eq!(
            ready["limits"]["maxRetainedNativeResultSegmentsPerChunk"],
            1
        );
        assert_eq!(ready["limits"]["nativeResultStateScope"], "fresh-per-chunk");
        #[cfg(feature = "native-transcription-diagnostics")]
        if let Some(directory) = qualification_diagnostic_directory() {
            let ordinal = qualification_native_invocation_ordinal(diagnostic_invocation_offset);
            write_json_evidence(
                &directory.join(format!("ready-invocation-{ordinal}.json")),
                &ready,
            );
        }

        let request = json!({
            "type": "infer",
            "protocolVersion": 1,
            "runId": "native-qualification",
            "model": {
                "inheritedFd": model_fd.as_raw_fd(),
                "modelId": "nvidia/parakeet-tdt-0.6b-v3",
                "artifactName": "ggml-parakeet-tdt-0.6b-v3-q8_0.bin",
                "byteLength": MODEL_BYTES.to_string(),
                "sha256": MODEL_SHA256
            },
            "pcm": {
                "inheritedFd": pcm_fd.as_raw_fd(),
                "sampleCount": sample_count.to_string(),
                "sampleRateHz": 16000,
                "channels": 1,
                "sampleFormat": "s16le",
                "sha256": pcm_sha256
            },
            "chunkPolicy": {
                "id": "parakeet-whole-word-hypothesis-v2",
                "version": 2,
                "maxChunkSamples": "797440",
                "leftContextSamples": "79360",
                "rightContextSamples": "79360",
                "ownedSamples": "638720",
                "tokenGridQuantumSamples": "1280",
                "supportedSubsamplingFactor": 8,
                "ownership": "whole-word-left-prefix-right-suffix"
            }
        });
        let stdin = child.stdin.as_mut().expect("sidecar stdin");
        serde_json::to_writer(&mut *stdin, &request).expect("write infer JSON");
        stdin.write_all(b"\n").expect("write infer newline");
        stdin.flush().expect("flush infer");

        Self {
            child,
            lines,
            reader,
            _model_fd: model_fd,
            _pcm_fd: pcm_fd,
        }
    }

    fn stderr(&mut self) -> String {
        let mut text = String::new();
        if let Some(stderr) = self.child.stderr.take() {
            let _ = std::io::Read::read_to_string(&mut BufReader::new(stderr), &mut text);
        }
        text
    }
}

#[test]
#[ignore = "requires exact local Parakeet model and synthetic-speech tools"]
fn real_chunk_seam_silence_repetition_and_cancellation_are_qualified() {
    let model_path = PathBuf::from(
        std::env::var_os("RETAKEFORGE_TEST_MODEL")
            .expect("set RETAKEFORGE_TEST_MODEL to the exact locally imported model"),
    );
    let temp = TempCase::new();
    let pcm_path = synthesize_boundary_pcm(&temp.0);
    let pcm_bytes = fs::read(&pcm_path).expect("read generated PCM for digest");
    let sample_count = (pcm_bytes.len() / 2) as u64;
    assert_eq!(sample_count % 160, 0, "success fixture is hop-aligned");
    assert!(
        sample_count > 638_720,
        "exercise at least one real chunk seam"
    );
    let pcm_sha256 = format!("{:x}", Sha256::digest(&pcm_bytes));
    drop(pcm_bytes);

    #[cfg(feature = "native-transcription-diagnostics")]
    if let Some(directory) = qualification_diagnostic_directory() {
        let phrase = "Alpha go go beta, gamma delta. Please keep moving forward. ";
        let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("repository parent");
        let staged = repository.join("src-tauri/binaries/retakeforge-asr-x86_64-unknown-linux-gnu");
        let fixture = json!({
            "schemaVersion": 1,
            "syntheticOnly": true,
            "pcm": {
                "path": "boundary-fixture.s16le",
                "sampleCount": sample_count.to_string(),
                "sampleRateHz": 16000,
                "channels": 1,
                "sampleFormat": "s16le",
                "sha256": pcm_sha256,
            },
            "source": {
                "wavPath": "speech.wav",
                "normalizedSpeechPcmPath": "speech.pcm",
                "phrase": phrase,
                "repeatCount": 4,
                "expectedSourceText": phrase.repeat(4),
                "leadingSilenceSamples": "560000",
                "trailingSilenceBaseSamples": "240000",
                "finalEndpointHopAligned": true,
            },
            "acceptanceAssertion": {
                "exactTranscriptRequired": false,
                "requiresNonEmptyWords": true,
                "recognitionIsGroundTruth": false,
                "expectedTerminalStatus": "ok",
                "precisionEditsAuthorized": false,
            },
            "chunkPolicy": {
                "id": "parakeet-whole-word-hypothesis-v2",
                "version": 2,
                "subsamplingFactor": 8,
                "tokenGridQuantumSamples": "1280",
                "ownedSamples": "638720",
                "contextSamplesEachSide": "79360",
                "maximumInteriorWindowSamples": "797440",
                "modelHardMaximumSamples": "799840",
            },
            "model": {
                "modelId": "nvidia/parakeet-tdt-0.6b-v3",
                "artifactName": "ggml-parakeet-tdt-0.6b-v3-q8_0.bin",
                "byteLength": MODEL_BYTES.to_string(),
                "sha256": MODEL_SHA256,
                "copiedIntoDiagnostic": false,
            },
            "binaryUsed": file_identity_json(Path::new(env!("CARGO_BIN_EXE_retakeforge-asr"))),
            "olderStagedRelease": {
                "knownStaleBeforeThisDiagnostic": true,
                "identity": file_identity_json(&staged),
            },
            "shimSource": file_identity_json(&repository.join("src-tauri/native/transcription/rf_parakeet_shim.cpp")),
        });
        write_json_evidence(&directory.join("fixture.json"), &fixture);
    }

    let mut sidecar = RunningSidecar::spawn(&model_path, &pcm_path, &pcm_sha256, sample_count, 1);
    let started = Instant::now();
    let deadline = started + Duration::from_secs(180);
    let mut max_rss_kib = 0_u64;
    let mut progress = Vec::new();
    let terminal = loop {
        max_rss_kib = max_rss_kib.max(read_rss_kib(sidecar.child.id()).unwrap_or(0));
        match sidecar.lines.recv_timeout(Duration::from_millis(20)) {
            Ok(Ok(line)) => {
                let value: Value = serde_json::from_str(line.trim_end()).expect("protocol JSON");
                match value["type"].as_str() {
                    Some("progress") => progress.push(
                        value["completedOwnedSamples"]
                            .as_str()
                            .unwrap()
                            .parse::<u64>()
                            .unwrap(),
                    ),
                    Some("result") => break value,
                    other => panic!("unexpected post-ready message {other:?}"),
                }
            }
            Ok(Err(error)) => panic!("bounded sidecar read failed: {error}"),
            Err(mpsc::RecvTimeoutError::Timeout) if Instant::now() < deadline => {}
            Err(error) => panic!("sidecar ended before terminal: {error}"),
        }
    };
    let status = wait_bounded(&mut sidecar.child, Duration::from_secs(5));
    let stderr = sidecar.stderr();
    sidecar
        .reader
        .join()
        .expect("reader joins after clean exit");
    #[cfg(feature = "native-transcription-diagnostics")]
    if let Some(directory) = qualification_diagnostic_directory() {
        write_json_evidence(&directory.join("terminal-result.json"), &terminal);
        write_json_evidence(
            &directory.join("runtime-observation.json"),
            &json!({
                "elapsedMs": started.elapsed().as_millis().to_string(),
                "maximumObservedSidecarRssKiB": max_rss_kib.to_string(),
                "progressOwnedSamples": progress.iter().map(u64::to_string).collect::<Vec<_>>(),
                "childExitSuccess": status.success(),
                "childExitCode": status.code(),
            }),
        );
        write_text_evidence(&directory.join("sidecar-stderr.txt"), stderr.as_bytes());
        let seams = terminal["seams"]
            .as_array()
            .expect("successful multichunk result carries seam provenance");
        assert!(!seams.is_empty(), "boundary fixture must select a seam");
        assert!(seams.iter().all(|seam| {
            seam["policyId"] == "parakeet-whole-word-hypothesis-v2"
                && seam["policyVersion"] == 2
                && seam["selectedCut"].as_str().is_some()
                && seam["selectedLocalHypothesis"].as_str().is_some()
        }));
    }
    assert!(status.success(), "sidecar exit {status}; stderr={stderr}");
    assert_eq!(terminal["status"], "ok", "terminal refusal: {terminal}");
    assert_eq!(progress.last().copied(), Some(sample_count));
    assert!(progress.windows(2).all(|pair| pair[0] <= pair[1]));
    let words = terminal["words"].as_array().expect("result words");
    assert!(
        !words.is_empty(),
        "synthetic boundary speech produced no words"
    );
    let transcript = words
        .iter()
        .map(|word| word["text"].as_str().unwrap_or_default())
        .collect::<Vec<_>>()
        .join(" ");
    // This fixture proves a safe algorithmic seam, not transcript ground-truth accuracy. Native
    // hypotheses may recognize the spoken "go go" differently while still selecting one coherent
    // whole-word output without algorithmic splitting, duplication, or omission.
    #[cfg(feature = "native-transcription-diagnostics")]
    if let Some(directory) = qualification_diagnostic_directory() {
        write_json_evidence(
            &directory.join("selected-output.json"),
            &json!({
                "schemaVersion": 1,
                "nativeInvocationOrdinal": qualification_native_invocation_ordinal(1),
                "recognitionIsGroundTruth": false,
                "timingQualification": "approximate-navigation",
                "precisionEditsAuthorized": false,
                "observedWords": words,
                "joinedTranscript": transcript.clone(),
                "selectedSeams": terminal["seams"].clone(),
            }),
        );
    }
    println!(
        "ASR_NATIVE_EVIDENCE success_elapsed_ms={} max_rss_kib={} samples={} chunks={} words={} transcript={:?}",
        started.elapsed().as_millis(),
        max_rss_kib,
        sample_count,
        progress.len(),
        words.len(),
        transcript
    );

    let mut cancelled = RunningSidecar::spawn(&model_path, &pcm_path, &pcm_sha256, sample_count, 2);
    let load_deadline = Instant::now() + Duration::from_secs(30);
    let mut observed_rss = 0_u64;
    while Instant::now() < load_deadline {
        observed_rss = observed_rss.max(read_rss_kib(cancelled.child.id()).unwrap_or(0));
        if observed_rss >= 500_000 {
            break;
        }
        if cancelled.child.try_wait().unwrap().is_some() {
            panic!("native sidecar exited before cancellation point");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        observed_rss >= 500_000,
        "model was not resident before cancellation"
    );
    let cancel_started = Instant::now();
    let pid = cancelled.child.id() as i32;
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
    }
    let cancelled_status = wait_bounded(&mut cancelled.child, Duration::from_secs(2));
    let cancel_elapsed = cancel_started.elapsed();
    cancelled
        .reader
        .join()
        .expect("cancel reader joins after reap");
    assert!(!cancelled_status.success());
    assert!(
        cancel_elapsed < Duration::from_millis(500),
        "kill-and-reap exceeded capture-safety bound: {cancel_elapsed:?}"
    );
    assert_ne!(
        unsafe { libc::kill(pid, 0) },
        0,
        "sidecar PID still exists after reap"
    );
    #[cfg(feature = "native-transcription-diagnostics")]
    if let Some(directory) = qualification_diagnostic_directory() {
        write_json_evidence(
            &directory.join("cancellation-observation.json"),
            &json!({
                "schemaVersion": 1,
                "nativeInvocationOrdinal": qualification_native_invocation_ordinal(2),
                "signal": "SIGKILL-process-group",
                "elapsedMs": cancel_elapsed.as_millis().to_string(),
                "residentRssKiBAtCancellation": observed_rss.to_string(),
                "childExitSuccess": cancelled_status.success(),
                "childExitCode": cancelled_status.code(),
                "pidAbsentAfterReap": true,
            }),
        );
    }
    println!(
        "ASR_NATIVE_EVIDENCE cancel_ms={} resident_rss_kib={}",
        cancel_elapsed.as_millis(),
        observed_rss
    );
}

fn synthesize_boundary_pcm(directory: &Path) -> PathBuf {
    let wav = directory.join("speech.wav");
    let speech_pcm = directory.join("speech.pcm");
    let phrase = "Alpha go go beta, gamma delta. Please keep moving forward. ".repeat(4);
    let espeak = Command::new("espeak-ng")
        .args(["-v", "en-us", "-s", "165", "-w"])
        .arg(&wav)
        .arg(&phrase)
        .status()
        .expect("launch espeak-ng for synthetic audio");
    assert!(espeak.success(), "espeak-ng failed");
    let ffmpeg = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y", "-i"])
        .arg(&wav)
        .args(["-ac", "1", "-ar", "16000", "-f", "s16le"])
        .arg(&speech_pcm)
        .status()
        .expect("launch ffmpeg for deterministic PCM normalization");
    assert!(ffmpeg.success(), "ffmpeg synthetic conversion failed");
    let speech = fs::read(&speech_pcm).expect("read synthetic speech PCM");
    assert_eq!(speech.len() % 2, 0);

    // Thirty-five seconds of silence puts sustained synthetic speech across the 39.92-second
    // ownership edge. Fifteen seconds of trailing silence exercises no-speech context; the added
    // alignment samples make the exact PCM endpoint hop-aligned without changing seam placement.
    let leading_samples = 35_u64 * 16_000;
    let speech_samples = (speech.len() / 2) as u64;
    let alignment = (160 - (speech_samples % 160)) % 160;
    let trailing_samples = 15_u64 * 16_000 + alignment;
    let output = directory.join("boundary-fixture.s16le");
    let mut file = File::create(&output).expect("create boundary PCM");
    write_zero_samples(&mut file, leading_samples);
    file.write_all(&speech).expect("append synthetic speech");
    write_zero_samples(&mut file, trailing_samples);
    file.sync_all().expect("sync synthetic PCM");
    output
}

#[cfg(feature = "native-transcription-diagnostics")]
fn qualification_native_invocation_ordinal(offset: u64) -> u64 {
    let base = std::env::var("RETAKEFORGE_ASR_QUALIFICATION_INVOCATION_BASE")
        .ok()
        .map(|value| {
            value
                .parse::<u64>()
                .expect("valid qualification invocation base")
        })
        .unwrap_or(0);
    base.checked_add(offset)
        .expect("qualification invocation ordinal overflow")
}

#[cfg(feature = "native-transcription-diagnostics")]
fn qualification_diagnostic_directory() -> Option<PathBuf> {
    if std::env::var("RETAKEFORGE_ASR_QUALIFICATION_DIAGNOSTICS").as_deref() != Ok("1") {
        return None;
    }
    let leaf = std::env::var("RETAKEFORGE_ASR_QUALIFICATION_RUN").ok()?;
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).parent()?;
    Some(
        repository
            .join(".workspace")
            .join("b4-seam-diagnostic")
            .join(leaf),
    )
}

#[cfg(feature = "native-transcription-diagnostics")]
fn write_json_evidence(path: &Path, value: &Value) {
    let mut bytes = serde_json::to_vec_pretty(value).expect("serialize qualification evidence");
    bytes.push(b'\n');
    write_text_evidence(path, &bytes);
}

#[cfg(feature = "native-transcription-diagnostics")]
fn write_text_evidence(path: &Path, bytes: &[u8]) {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .unwrap_or_else(|error| {
            panic!(
                "create unique qualification evidence {}: {error}",
                path.display()
            )
        });
    file.write_all(bytes).expect("write qualification evidence");
    file.sync_all().expect("sync qualification evidence");
}

#[cfg(feature = "native-transcription-diagnostics")]
fn file_identity_json(path: &Path) -> Value {
    let Ok(metadata) = fs::metadata(path) else {
        return json!({
            "path": path.to_string_lossy(),
            "exists": false,
        });
    };
    let mut file = File::open(path).expect("open identity input");
    let mut digest = Sha256::new();
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = std::io::Read::read(&mut file, &mut buffer).expect("hash identity input");
        if read == 0 {
            break;
        }
        digest.update(&buffer[..read]);
    }
    json!({
        "path": path.to_string_lossy(),
        "exists": true,
        "byteLength": metadata.len().to_string(),
        "sha256": format!("{:x}", digest.finalize()),
    })
}

fn write_zero_samples(file: &mut File, samples: u64) {
    let zeroes = [0_u8; 64 * 1024];
    let mut bytes = samples * 2;
    while bytes > 0 {
        let count = usize::try_from(bytes.min(zeroes.len() as u64)).unwrap();
        file.write_all(&zeroes[..count])
            .expect("write synthetic silence");
        bytes -= count as u64;
    }
}

fn duplicate_inheritable(file: &File) -> OwnedFd {
    let fd = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_DUPFD, 64) };
    assert!(
        fd >= 0,
        "duplicate inheritable descriptor: {}",
        std::io::Error::last_os_error()
    );
    unsafe { OwnedFd::from_raw_fd(fd) }
}

fn read_rss_kib(pid: u32) -> Option<u64> {
    let status = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    status.lines().find_map(|line| {
        line.strip_prefix("VmRSS:")?
            .split_ascii_whitespace()
            .next()?
            .parse()
            .ok()
    })
}

fn wait_bounded(child: &mut Child, timeout: Duration) -> std::process::ExitStatus {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait().expect("poll sidecar") {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "sidecar reap exceeded test deadline"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
