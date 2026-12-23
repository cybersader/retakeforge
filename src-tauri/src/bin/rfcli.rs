//! retakeforge-cli: rapid testing CLI for developers and automated testing
//!
//! Provides direct access to RetakeForge backend operations without the Tauri GUI.
//! Useful for automated testing, CI/CD, and debugging.
//!
//! Usage:
//!   bun run cli -- <command> [args]
//!   bun run cli:selftest
//!   bun run cli -- segment create "Intro"
//!   bun run cli -- logs --tail 20 --filter "GOP"

use clap::{Parser, Subcommand};
use std::path::PathBuf;

// Import RetakeForge modules (same crate)
use retakeforge::buffer::{GopBuffer, RingBuffer};
use retakeforge::edit::EditState;
use retakeforge::segment::{SessionMetadata, TakeState};
use retakeforge::settings::AppSettings;

#[derive(Parser)]
#[command(name = "retakeforge-cli")]
#[command(about = "RetakeForge testing CLI — rapid backend testing without GUI")]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Log verbosity (error, warn, info, debug, trace)
    #[arg(long, default_value = "warn", global = true)]
    log_level: String,
}

#[derive(Subcommand)]
enum Commands {
    /// Show system status (ports, prerequisites, app state)
    Status,

    /// Start RTMP server standalone (headless, no GUI)
    Serve {
        /// Port to listen on
        #[arg(short, long, default_value = "1935")]
        port: u16,
    },

    /// Segment and take operations (on fresh in-memory session)
    Segment {
        #[command(subcommand)]
        action: SegmentAction,
    },

    /// Read and parse log files
    Logs {
        #[command(subcommand)]
        action: LogsAction,
    },

    /// Take a screenshot of the RetakeForge window (or full screen as fallback)
    Screenshot {
        /// Output path for the screenshot
        #[arg(short, long, default_value = "screenshot.png")]
        output: String,

        /// Capture full screen instead of trying to find app window
        #[arg(long)]
        fullscreen: bool,
    },

    /// Quick self-test of core backend operations (no GUI needed)
    SelfTest,

    /// Full integration test of segment/take workflows
    IntegrationTest,

    /// Verify a running app instance is healthy (checks port + logs)
    SmokeTest,

    /// Control OBS via WebSocket (start/stop stream, check status)
    Obs {
        /// OBS WebSocket password (or set OBS_WS_PASSWORD env var)
        #[arg(short, long, env = "OBS_WS_PASSWORD")]
        password: Option<String>,

        #[command(subcommand)]
        action: ObsAction,
    },

    /// Check prerequisites (Rust, FFmpeg, Bun, ports)
    Doctor,
}

#[derive(Subcommand)]
enum SegmentAction {
    /// Create a new segment
    Create {
        /// Optional label for the segment
        label: Option<String>,
    },
    /// List all segments and takes
    List,
    /// Retry (new take) in a segment
    Retry {
        /// Segment ID
        segment_id: u64,
    },
    /// Set take state
    SetState {
        /// Take ID
        take_id: u64,
        /// State: Active, Superseded, Alternative, Discarded, Abandoned
        state: String,
    },
    /// Show export preview
    Preview,
}

#[derive(Subcommand)]
enum LogsAction {
    /// Show recent log lines (default)
    Tail {
        /// Number of recent lines to show
        #[arg(short = 'n', long, default_value = "50")]
        lines: usize,

        /// Filter logs by pattern (case-insensitive substring match)
        #[arg(short, long)]
        filter: Option<String>,

        /// Show only error/warn level entries
        #[arg(long)]
        errors: bool,

        /// Output as JSON for machine parsing
        #[arg(long)]
        json: bool,
    },
    /// Package all log files into a zip for sharing/debugging
    Package {
        /// Output zip file path
        #[arg(short, long, default_value = "retakeforge-logs.zip")]
        output: String,
    },
    /// Show log file locations and sizes
    Info,
    /// Clear old log files (keeps current day)
    Clean,
}

#[derive(Subcommand)]
enum ObsAction {
    /// Check OBS connection status
    Status,
    /// Start streaming in OBS (to rtmp://localhost:1935/live)
    StartStream,
    /// Stop streaming in OBS
    StopStream,
    /// Get current OBS scene and streaming info
    Info,
}

// ─── Logging ───────────────────────────────────────────

fn init_logging(level: &str) {
    use tracing_subscriber::{fmt, prelude::*, EnvFilter};

    let filter = EnvFilter::try_new(level).unwrap_or_else(|_| EnvFilter::new("warn"));

    tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().with_target(true).with_level(true).compact())
        .init();
}

// ─── Log File Helpers ──────────────────────────────────

fn find_log_dir() -> PathBuf {
    let cwd = std::env::current_dir().unwrap_or_default();

    // Build list of candidate directories
    let mut candidates: Vec<PathBuf> = vec![cwd.join("logs")];

    // Parent directory (handles running from src-tauri/)
    if let Some(parent) = cwd.parent() {
        candidates.push(parent.join("logs"));
    }

    // Also try grandparent (handles running from src-tauri/target/debug/)
    if let Some(parent) = cwd.parent() {
        if let Some(grandparent) = parent.parent() {
            candidates.push(grandparent.join("logs"));
        }
    }

    // When run via cargo from src-tauri/, the exe lives in src-tauri/target/debug/
    // but cwd is src-tauri/. So parent/logs = project-root/logs
    // Also try exe location-based paths
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            // exe is at src-tauri/target/debug/retakeforge-cli.exe
            // logs are at ../../logs (relative to src-tauri/) = ../../../logs (relative to exe)
            for ancestor in exe_dir.ancestors().take(5) {
                let candidate = ancestor.join("logs");
                if !candidates.contains(&candidate) {
                    candidates.push(candidate);
                }
            }
        }
    }

    // Debug: show what we're checking (enabled with --log-level=debug)
    tracing::debug!("CWD: {:?}", cwd);
    if let Ok(exe) = std::env::current_exe() {
        tracing::debug!("EXE: {:?}", exe);
    }

    for candidate in &candidates {
        let exists = candidate.exists();
        tracing::debug!("  Checking {:?} -> exists={}", candidate, exists);
        if exists && candidate.is_dir() {
            return candidate.clone();
        }
    }
    cwd.join("logs")
}

fn find_latest_log() -> Option<PathBuf> {
    // Search all candidate log dirs, not just the first existing one
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut all_candidates = vec![cwd.join("logs")];
    if let Some(parent) = cwd.parent() {
        all_candidates.push(parent.join("logs"));
    }
    if let Ok(exe) = std::env::current_exe() {
        for ancestor in exe.ancestors().take(5) {
            let c = ancestor.join("logs");
            if !all_candidates.contains(&c) {
                all_candidates.push(c);
            }
        }
    }

    let mut best: Option<(PathBuf, std::time::SystemTime)> = None;

    for dir in &all_candidates {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let name = entry.file_name().to_string_lossy().to_string();
                if name.starts_with("retakeforge") {
                    let modified = entry.metadata().ok().and_then(|m| m.modified().ok());
                    if let Some(mod_time) = modified {
                        if best.as_ref().map_or(true, |(_, t)| mod_time > *t) {
                            best = Some((entry.path(), mod_time));
                        }
                    }
                }
            }
        }
    }

    best.map(|(path, _)| path)
}

// ─── Test Helpers ──────────────────────────────────────

struct TestRunner {
    passed: usize,
    failed: usize,
    current_test: String,
}

impl TestRunner {
    fn new() -> Self {
        Self {
            passed: 0,
            failed: 0,
            current_test: String::new(),
        }
    }

    fn test(&mut self, name: &str) {
        self.current_test = name.to_string();
        print!("  {}... ", name);
    }

    fn ok(&mut self, detail: &str) {
        println!("OK {}", if detail.is_empty() { "" } else { detail });
        self.passed += 1;
    }

    fn fail(&mut self, detail: &str) {
        println!("FAIL {}", detail);
        self.failed += 1;
    }

    fn assert_eq<T: PartialEq + std::fmt::Debug>(&mut self, got: T, expected: T, detail: &str) {
        if got == expected {
            self.ok(detail);
        } else {
            self.fail(&format!(
                "expected {:?}, got {:?} — {}",
                expected, got, detail
            ));
        }
    }

    fn assert_true(&mut self, cond: bool, detail: &str) {
        if cond {
            self.ok(detail);
        } else {
            self.fail(detail);
        }
    }

    fn summary(&self) -> bool {
        println!(
            "\n=== Results: {} passed, {} failed ===",
            self.passed, self.failed
        );
        self.failed == 0
    }
}

// ─── Commands ──────────────────────────────────────────

fn cmd_status() {
    println!("=== RetakeForge Status ===\n");

    // Port 1935
    let rtmp_in_use = std::net::TcpStream::connect_timeout(
        &"127.0.0.1:1935".parse().unwrap(),
        std::time::Duration::from_millis(500),
    )
    .is_ok();

    if rtmp_in_use {
        println!("[OK] Port 1935 active (app or RTMP server running)");
    } else {
        let can_bind = std::net::TcpListener::bind("127.0.0.1:1935").is_ok();
        if can_bind {
            println!("[--] Port 1935 available (app not running)");
        } else {
            println!("[!!] Port 1935 blocked by another process");
        }
    }

    // FFmpeg
    match std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
    {
        Ok(out) if out.status.success() => {
            let ver = String::from_utf8_lossy(&out.stdout);
            println!("[OK] FFmpeg: {}", ver.lines().next().unwrap_or("found"));
        }
        _ => println!("[!!] FFmpeg not found"),
    }

    // Latest log
    match find_latest_log() {
        Some(path) => {
            let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            println!("[OK] Latest log: {} ({} bytes)", path.display(), size);
        }
        None => println!("[--] No log files found"),
    }

    // OBS process detection (Windows)
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq obs64.exe", "/NH"])
            .output()
        {
            let output = String::from_utf8_lossy(&out.stdout);
            if output.contains("obs64.exe") {
                println!("[OK] OBS Studio running");
            } else {
                println!("[--] OBS Studio not detected");
            }
        }
    }

    // RetakeForge process detection (Windows)
    #[cfg(target_os = "windows")]
    {
        if let Ok(out) = std::process::Command::new("tasklist")
            .args(["/FI", "IMAGENAME eq retakeforge.exe", "/NH"])
            .output()
        {
            let output = String::from_utf8_lossy(&out.stdout);
            if output.contains("retakeforge.exe") {
                println!("[OK] RetakeForge app running");
            } else {
                println!("[--] RetakeForge app not running");
            }
        }
    }

    println!();
}

fn cmd_logs(action: LogsAction) {
    match action {
        LogsAction::Tail {
            lines,
            filter,
            errors,
            json,
        } => cmd_logs_tail(lines, filter, errors, json),
        LogsAction::Package { output } => cmd_logs_package(&output),
        LogsAction::Info => cmd_logs_info(),
        LogsAction::Clean => cmd_logs_clean(),
    }
}

fn cmd_logs_package(output: &str) {
    // Find all log files and zip them
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut log_files: Vec<PathBuf> = Vec::new();

    // Search candidate dirs
    let candidates = [cwd.join("logs"), cwd.join("../logs")];
    for dir in &candidates {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                if entry.file_name().to_string_lossy().contains("retakeforge") {
                    log_files.push(entry.path());
                }
            }
        }
    }

    if log_files.is_empty() {
        println!("No log files found to package.");
        return;
    }

    // Use PowerShell on Windows, zip on Unix
    #[cfg(target_os = "windows")]
    {
        let files_csv: String = log_files
            .iter()
            .map(|p| format!("'{}'", p.display()))
            .collect::<Vec<_>>()
            .join(",");
        let ps = format!(
            "Compress-Archive -Path {} -DestinationPath '{}' -Force",
            files_csv, output
        );
        match std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps])
            .output()
        {
            Ok(out) if out.status.success() => {
                println!("Packaged {} log files to: {}", log_files.len(), output);
            }
            _ => {
                eprintln!("Failed to create zip. Files found:");
                for f in &log_files {
                    eprintln!("  {}", f.display());
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    {
        println!("Log files found ({}):", log_files.len());
        for f in &log_files {
            let size = std::fs::metadata(f).map(|m| m.len()).unwrap_or(0);
            println!("  {} ({} bytes)", f.display(), size);
        }
        println!(
            "\nTo package: tar -czf {} {}",
            output,
            log_files
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(" ")
        );
    }
}

fn cmd_logs_info() {
    let cwd = std::env::current_dir().unwrap_or_default();
    let candidates = [cwd.join("logs"), cwd.join("../logs")];

    println!("=== Log Files ===\n");
    let mut found_any = false;

    for dir in &candidates {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let path = entry.path();
                if path.is_file() {
                    let size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
                    let size_str = if size > 1_000_000 {
                        format!("{:.1} MB", size as f64 / 1_000_000.0)
                    } else if size > 1_000 {
                        format!("{:.1} KB", size as f64 / 1_000.0)
                    } else {
                        format!("{} B", size)
                    };
                    println!("  {} ({})", path.display(), size_str);
                    found_any = true;
                }
            }
        }
    }

    if !found_any {
        println!("  No log files found.");
    }
}

fn cmd_logs_clean() {
    let cwd = std::env::current_dir().unwrap_or_default();
    let candidates = [cwd.join("logs"), cwd.join("../logs")];
    let today = chrono::Utc::now().format("%Y-%m-%d").to_string();
    let mut removed = 0;

    for dir in &candidates {
        if let Ok(entries) = std::fs::read_dir(dir) {
            for entry in entries.filter_map(|e| e.ok()) {
                let name = entry.file_name().to_string_lossy().to_string();
                // Keep today's logs and non-retakeforge files
                if name.starts_with("retakeforge") && !name.contains(&today) {
                    if let Ok(_) = std::fs::remove_file(entry.path()) {
                        println!("  Removed: {}", name);
                        removed += 1;
                    }
                }
            }
        }
    }

    if removed == 0 {
        println!("No old log files to clean.");
    } else {
        println!("\nCleaned {} old log files.", removed);
    }
}

fn cmd_logs_tail(tail: usize, filter: Option<String>, errors: bool, json: bool) {
    let log_path = match find_latest_log() {
        Some(p) => p,
        None => {
            eprintln!("No log files found. Start the app first: bun start");
            std::process::exit(1);
        }
    };

    let content = match std::fs::read_to_string(&log_path) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Failed to read {}: {}", log_path.display(), e);
            std::process::exit(1);
        }
    };

    let lines: Vec<&str> = content.lines().collect();
    let start = lines.len().saturating_sub(tail);
    let recent = &lines[start..];

    let filtered: Vec<&&str> = recent
        .iter()
        .filter(|l| {
            if errors {
                l.contains("ERROR") || l.contains("WARN")
            } else {
                true
            }
        })
        .filter(|l| {
            if let Some(ref pat) = filter {
                l.to_lowercase().contains(&pat.to_lowercase())
            } else {
                true
            }
        })
        .collect();

    if json {
        let entries: Vec<serde_json::Value> = filtered
            .iter()
            .enumerate()
            .map(|(i, l)| {
                // Extract ISO 8601 timestamp from tracing format: 2026-03-16T20:46:31.370101Z
                let ts = l.find('Z').and_then(|z_pos| {
                    if z_pos >= 20 && z_pos <= 35 {
                        Some(l[..=z_pos].trim().to_string())
                    } else {
                        None
                    }
                });
                let level = if l.contains("ERROR") {
                    "error"
                } else if l.contains("WARN") {
                    "warn"
                } else if l.contains("DEBUG") {
                    "debug"
                } else if l.contains("TRACE") {
                    "trace"
                } else {
                    "info"
                };
                serde_json::json!({
                    "index": i,
                    "level": level,
                    "timestamp": ts,
                    "raw": l,
                })
            })
            .collect();
        println!(
            "{}",
            serde_json::to_string_pretty(&entries).unwrap_or_default()
        );
    } else {
        println!(
            "--- {} (showing {} of {} lines) ---\n",
            log_path.file_name().unwrap_or_default().to_string_lossy(),
            filtered.len(),
            lines.len()
        );
        for line in filtered {
            println!("{}", line);
        }
    }
}

fn cmd_screenshot(output: &str, fullscreen: bool) {
    #[cfg(target_os = "windows")]
    {
        let ps_script = if fullscreen {
            format!(
                r#"
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing
$screen = [System.Windows.Forms.Screen]::PrimaryScreen
$bitmap = New-Object System.Drawing.Bitmap($screen.Bounds.Width, $screen.Bounds.Height)
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$graphics.CopyFromScreen($screen.Bounds.Location, [System.Drawing.Point]::Empty, $screen.Bounds.Size)
$bitmap.Save('{}')
$graphics.Dispose()
$bitmap.Dispose()
"#,
                output.replace('\'', "''")
            )
        } else {
            // Try to find and capture the RetakeForge window specifically
            format!(
                r#"
Add-Type @"
using System;
using System.Runtime.InteropServices;
using System.Drawing;
using System.Drawing.Imaging;
public class WindowCapture {{
    [DllImport("user32.dll")] public static extern IntPtr FindWindow(string lpClassName, string lpWindowName);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr hWnd, out RECT lpRect);
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern bool PrintWindow(IntPtr hWnd, IntPtr hdcBlt, uint nFlags);
    [StructLayout(LayoutKind.Sequential)] public struct RECT {{
        public int Left, Top, Right, Bottom;
    }}
}}
"@
$hwnd = [WindowCapture]::FindWindow([NullString]::Value, 'RetakeForge')
if ($hwnd -eq [IntPtr]::Zero) {{
    # Try partial match via EnumWindows
    $found = $false
    Get-Process | Where-Object {{ $_.MainWindowTitle -like '*RetakeForge*' -or $_.MainWindowTitle -like '*retakeforge*' }} | ForEach-Object {{
        $hwnd = $_.MainWindowHandle
        $found = $true
    }}
    if (-not $found) {{
        Write-Host 'FALLBACK: RetakeForge window not found, capturing full screen'
        Add-Type -AssemblyName System.Windows.Forms
        Add-Type -AssemblyName System.Drawing
        $screen = [System.Windows.Forms.Screen]::PrimaryScreen
        $bitmap = New-Object System.Drawing.Bitmap($screen.Bounds.Width, $screen.Bounds.Height)
        $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
        $graphics.CopyFromScreen($screen.Bounds.Location, [System.Drawing.Point]::Empty, $screen.Bounds.Size)
        $bitmap.Save('{output}')
        $graphics.Dispose()
        $bitmap.Dispose()
        exit 0
    }}
}}
$rect = New-Object WindowCapture+RECT
[WindowCapture]::GetWindowRect($hwnd, [ref]$rect) | Out-Null
$w = $rect.Right - $rect.Left
$h = $rect.Bottom - $rect.Top
if ($w -le 0 -or $h -le 0) {{
    Write-Host 'Window has zero size (minimized?), capturing full screen'
    Add-Type -AssemblyName System.Windows.Forms
    Add-Type -AssemblyName System.Drawing
    $screen = [System.Windows.Forms.Screen]::PrimaryScreen
    $bitmap = New-Object System.Drawing.Bitmap($screen.Bounds.Width, $screen.Bounds.Height)
    $graphics = [System.Drawing.Graphics]::FromImage($bitmap)
    $graphics.CopyFromScreen($screen.Bounds.Location, [System.Drawing.Point]::Empty, $screen.Bounds.Size)
    $bitmap.Save('{output}')
    $graphics.Dispose()
    $bitmap.Dispose()
    exit 0
}}
Add-Type -AssemblyName System.Drawing
$bitmap = New-Object System.Drawing.Bitmap($w, $h)
$graphics = [System.Drawing.Graphics]::FromImage($bitmap)
$graphics.CopyFromScreen($rect.Left, $rect.Top, 0, 0, (New-Object System.Drawing.Size($w, $h)))
$bitmap.Save('{output}')
$graphics.Dispose()
$bitmap.Dispose()
Write-Host "Captured RetakeForge window ($($w)x$($h))"
"#,
                output = output.replace('\'', "''")
            )
        };

        match std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &ps_script])
            .output()
        {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr = String::from_utf8_lossy(&out.stderr);
                if out.status.success() {
                    println!("Screenshot saved to: {}", output);
                    if !stdout.trim().is_empty() {
                        println!("{}", stdout.trim());
                    }
                } else {
                    eprintln!("Screenshot failed: {}{}", stdout, stderr);
                }
            }
            Err(e) => eprintln!("Failed to run PowerShell: {}", e),
        }
    }

    #[cfg(target_os = "macos")]
    {
        let _ = fullscreen; // macOS screencapture handles window targeting differently
        match std::process::Command::new("screencapture")
            .args(["-x", output])
            .output()
        {
            Ok(out) if out.status.success() => println!("Screenshot saved to: {}", output),
            _ => eprintln!("Screenshot failed"),
        }
    }

    #[cfg(target_os = "linux")]
    {
        let _ = fullscreen;
        match std::process::Command::new("import")
            .args(["-window", "root", output])
            .output()
        {
            Ok(out) if out.status.success() => println!("Screenshot saved to: {}", output),
            _ => eprintln!("Screenshot failed. Install ImageMagick."),
        }
    }
}

fn cmd_self_test() {
    println!("=== RetakeForge Self-Test ===\n");
    let mut t = TestRunner::new();

    // Buffer
    t.test("Buffer creation");
    let buffer = RingBuffer::with_defaults();
    t.assert_eq(buffer.len(), 0, "");

    // Session
    t.test("Session create segment");
    let mut session = SessionMetadata::new();
    let seg = session.create_segment(Some("Test".to_string()));
    t.assert_eq(seg.takes.len(), 1, "(1 take)");

    t.test("Retry take");
    let take = session.retry_take(1).unwrap();
    t.assert_true(
        take.state == TakeState::Active && session.segments[0].takes.len() == 2,
        "(2 takes, latest active)",
    );

    t.test("Take state management");
    session.set_take_state(1, TakeState::Discarded);
    t.assert_eq(session.segments[0].takes[0].state, TakeState::Discarded, "");

    t.test("Set take active supersedes others");
    session.set_take_state(1, TakeState::Active);
    t.assert_eq(
        session.segments[0].takes[1].state,
        TakeState::Superseded,
        "",
    );

    // Edit state
    t.test("EDL exclude + undo");
    let mut edit = EditState::new();
    edit.exclude(vec![100, 200, 300]);
    edit.undo();
    t.assert_eq(edit.info().excluded_count, 0, "(undo restores)");

    t.test("EDL redo");
    edit.redo();
    t.assert_eq(edit.info().excluded_count, 3, "(redo re-applies)");

    // Settings
    t.test("Settings defaults");
    let settings = AppSettings::default();
    t.assert_true(settings.default_rewind_seconds > 0.0, "");

    // Export sequence
    t.test("Export sequence");
    let export = session.get_export_sequence();
    t.assert_eq(export.len(), 1, "(1 active take)");

    // FFmpeg
    t.test("FFmpeg available");
    match std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
    {
        Ok(out) if out.status.success() => t.ok(""),
        _ => t.fail("(needed for export)"),
    }

    if !t.summary() {
        std::process::exit(1);
    }
}

fn cmd_integration_test() {
    println!("=== RetakeForge Integration Test ===\n");
    println!("Testing full segment/take workflow...\n");
    let mut t = TestRunner::new();

    let mut session = SessionMetadata::new();

    // Simulate a recording session
    t.test("Create 3 segments");
    session.create_segment(Some("Intro".to_string()));
    session.create_segment(Some("Main Content".to_string()));
    session.create_segment(None);
    t.assert_eq(session.segments.len(), 3, "");

    t.test("Auto-label for unlabeled segment");
    let label = SessionMetadata::segment_display_label(&session.segments[2]);
    t.assert_eq(label, "Segment 3".to_string(), "");

    // Simulate GOPs arriving — on_gop_pushed assigns to the most recently
    // created pending take (walks segments in reverse). In live recording,
    // you create one segment at a time, so this is correct behavior.
    t.test("GOP push assigns to most recent pending take");
    session.on_gop_pushed(1000);
    // Segment 3 was created last, so its take gets the first GOP
    t.assert_eq(
        session.segments[2].takes[0].start_pts_ms,
        Some(1000),
        "(seg3 gets first GOP)",
    );

    t.test("Second GOP goes to next pending take");
    session.on_gop_pushed(2000);
    t.assert_eq(
        session.segments[1].takes[0].start_pts_ms,
        Some(2000),
        "(seg2 gets second)",
    );

    t.test("Third GOP goes to remaining pending take");
    session.on_gop_pushed(3000);
    t.assert_eq(
        session.segments[0].takes[0].start_pts_ms,
        Some(3000),
        "(seg1 gets third)",
    );

    // Simulate retry
    t.test("Retry in segment 2");
    session.end_current_take(4000);
    session.retry_take(2);
    t.assert_eq(session.segments[1].takes.len(), 2, "(original + retry)");

    t.test("Original take superseded");
    t.assert_eq(
        session.segments[1].takes[0].state,
        TakeState::Superseded,
        "",
    );

    t.test("New take pending (no start_pts yet)");
    t.assert_eq(session.segments[1].takes[1].start_pts_ms, None, "");

    t.test("New take receives GOP");
    session.on_gop_pushed(5000);
    t.assert_eq(session.segments[1].takes[1].start_pts_ms, Some(5000), "");

    // Simulate segment reorder
    t.test("Reorder segments: 3, 1, 2");
    session.reorder_segments(&[3, 1, 2]);
    t.assert_eq(session.segments[0].label.clone(), None, "(was Segment 3)");
    t.assert_eq(
        session.segments[1].label.clone(),
        Some("Intro".to_string()),
        "",
    );
    t.assert_eq(
        session.segments[2].label.clone(),
        Some("Main Content".to_string()),
        "",
    );

    // Move take between segments
    t.test("Move superseded take from seg2 to seg1");
    let sup_take_id = session.segments[2].takes[0].id; // The superseded one
    let seg1_id = session.segments[1].id;
    session.move_take(sup_take_id, seg1_id);
    t.assert_eq(session.segments[1].takes.len(), 2, "(original + moved)");
    t.assert_eq(session.segments[2].takes.len(), 1, "(only retry remains)");

    // Export sequence
    t.test("Export sequence has 3 active takes");
    let export = session.get_export_sequence();
    t.assert_eq(export.len(), 3, "");

    t.test("All export takes are Active");
    t.assert_true(export.iter().all(|t| t.state == TakeState::Active), "");

    // Discard a take
    t.test("Discard a take removes from export");
    let take_to_discard = session.segments[0].takes[0].id;
    session.set_take_state(take_to_discard, TakeState::Discarded);
    let export = session.get_export_sequence();
    t.assert_eq(export.len(), 2, "(one segment has no active take)");

    // Rename
    t.test("Rename segment");
    let seg_id = session.segments[0].id;
    session.rename_segment(seg_id, Some("Conclusion".to_string()));
    t.assert_eq(
        session.segments[0].label.clone(),
        Some("Conclusion".to_string()),
        "",
    );

    // Clear
    t.test("Clear session");
    session.clear();
    t.assert_eq(session.segments.len(), 0, "");

    // Buffer + edit integration
    t.test("Buffer with edit state");
    let buffer = RingBuffer::with_defaults();
    let mut edit = EditState::new();
    // Simulate: push some GOPs, exclude some, verify exportable count
    // (Can't push real GOPs without RTMP data, but we can test the edit layer)
    edit.exclude(vec![100, 200, 300]);
    edit.include(vec![200]);
    t.assert_eq(edit.info().excluded_count, 2, "(100, 300 excluded)");
    t.assert_true(!edit.is_excluded(200), "(200 re-included)");
    let _ = buffer; // Buffer is empty but that's fine for this test

    if !t.summary() {
        std::process::exit(1);
    }
}

fn cmd_smoke_test() {
    println!("=== RetakeForge Smoke Test (Running App) ===\n");
    let mut t = TestRunner::new();

    // Check if app is running via port
    t.test("RTMP port 1935 reachable");
    let connected = std::net::TcpStream::connect_timeout(
        &"127.0.0.1:1935".parse().unwrap(),
        std::time::Duration::from_secs(2),
    )
    .is_ok();
    if connected {
        t.ok("(app is listening)");
    } else {
        t.fail("(app not running — start with: bun start)");
        println!("\nSmoke test requires a running app. Start it first.\n");
        std::process::exit(1);
    }

    // Check log file exists and is recent
    t.test("Log file exists and recent");
    match find_latest_log() {
        Some(path) => {
            let modified = std::fs::metadata(&path)
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|t| t.elapsed().ok())
                .map(|d| d.as_secs());
            match modified {
                Some(secs) if secs < 300 => t.ok(&format!("(updated {}s ago)", secs)),
                Some(secs) => t.fail(&format!("(stale — {}s ago)", secs)),
                None => t.fail("(can't read timestamp)"),
            }
        }
        None => t.fail("(no log file)"),
    }

    // Check log for startup messages
    t.test("Startup log entries present");
    if let Some(path) = find_latest_log() {
        if let Ok(content) = std::fs::read_to_string(&path) {
            let has_rtmp = content.contains("RTMP server listening");
            let has_shortcut = content.contains("Registered global shortcut");
            if has_rtmp && has_shortcut {
                t.ok("(RTMP + shortcuts registered)");
            } else {
                t.fail(&format!(
                    "(RTMP: {}, shortcuts: {})",
                    has_rtmp, has_shortcut
                ));
            }
        } else {
            t.fail("(can't read log)");
        }
    } else {
        t.fail("(no log file)");
    }

    // Check for errors in recent log
    t.test("No errors in recent log");
    if let Some(path) = find_latest_log() {
        if let Ok(content) = std::fs::read_to_string(&path) {
            let lines: Vec<&str> = content.lines().collect();
            let recent = &lines[lines.len().saturating_sub(100)..];
            let errors: Vec<&&str> = recent.iter().filter(|l| l.contains("ERROR")).collect();
            if errors.is_empty() {
                t.ok("(last 100 lines clean)");
            } else {
                t.fail(&format!("({} errors found)", errors.len()));
                for e in errors.iter().take(3) {
                    println!("    > {}", e);
                }
            }
        } else {
            t.fail("(can't read log)");
        }
    } else {
        t.fail("(no log file)");
    }

    if !t.summary() {
        std::process::exit(1);
    }
}

fn cmd_segment(action: SegmentAction) {
    let mut session = SessionMetadata::new();

    match action {
        SegmentAction::Create { label } => {
            let seg = session.create_segment(label);
            println!("{}", serde_json::to_string_pretty(seg).unwrap_or_default());
        }
        SegmentAction::List => {
            if session.segments.is_empty() {
                println!("No segments. (Fresh in-memory session)");
                println!("Hint: This operates on a fresh session. Use 'integration-test' for workflow testing.");
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&session.segments).unwrap_or_default()
                );
            }
        }
        SegmentAction::Retry { segment_id } => match session.retry_take(segment_id) {
            Some(take) => println!("{}", serde_json::to_string_pretty(take).unwrap_or_default()),
            None => eprintln!("Segment {} not found", segment_id),
        },
        SegmentAction::SetState { take_id, state } => match TakeState::from_str(&state) {
            Some(s) => match session.set_take_state(take_id, s) {
                Some(take) => {
                    println!("{}", serde_json::to_string_pretty(take).unwrap_or_default())
                }
                None => eprintln!("Take {} not found", take_id),
            },
            None => eprintln!(
                "Invalid state: {}. Use: Active, Superseded, Alternative, Discarded, Abandoned",
                state
            ),
        },
        SegmentAction::Preview => {
            let export = session.get_export_sequence();
            if export.is_empty() {
                println!("No active takes for export.");
            } else {
                for take in export {
                    println!(
                        "Segment {} | Take {} | {:?} | pts: {:?}..{:?}",
                        take.segment_id, take.id, take.state, take.start_pts_ms, take.end_pts_ms
                    );
                }
            }
        }
    }
}

fn cmd_doctor() {
    println!("=== RetakeForge Doctor ===\n");

    // Rust
    match std::process::Command::new("rustc")
        .arg("--version")
        .output()
    {
        Ok(out) if out.status.success() => {
            println!("[OK] Rust: {}", String::from_utf8_lossy(&out.stdout).trim())
        }
        _ => println!("[!!] Rust not found — https://rustup.rs/"),
    }

    // Bun
    match std::process::Command::new("bun").arg("--version").output() {
        Ok(out) if out.status.success() => {
            println!("[OK] Bun: {}", String::from_utf8_lossy(&out.stdout).trim())
        }
        _ => {
            println!("[--] Bun not found — https://bun.sh/");
            if let Ok(out) = std::process::Command::new("npm").arg("--version").output() {
                if out.status.success() {
                    println!(
                        "[OK] npm: {} (fallback)",
                        String::from_utf8_lossy(&out.stdout).trim()
                    );
                }
            }
        }
    }

    // FFmpeg
    match std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
    {
        Ok(out) if out.status.success() => {
            let ver = String::from_utf8_lossy(&out.stdout);
            println!("[OK] FFmpeg: {}", ver.lines().next().unwrap_or("found"));
        }
        _ => println!("[!!] FFmpeg not found — needed for export"),
    }

    // Port 1935
    match std::net::TcpListener::bind("127.0.0.1:1935") {
        Ok(_) => println!("[OK] Port 1935 available"),
        Err(_) => println!("[!!] Port 1935 in use"),
    }

    // Log dir
    let log_dir = find_log_dir();
    if log_dir.exists() {
        let count = std::fs::read_dir(&log_dir).map(|d| d.count()).unwrap_or(0);
        println!(
            "[OK] Log directory: {} ({} files)",
            log_dir.display(),
            count
        );
    } else {
        println!("[--] Log directory not found (created on first app run)");
    }

    println!();
}

// ─── OBS Commands ──────────────────────────────────────

async fn cmd_obs(action: ObsAction, password: Option<String>) {
    use obws::Client;

    let connect = async {
        match Client::connect("localhost", 4455, password.as_deref()).await {
            Ok(client) => Some(client),
            Err(e) => {
                eprintln!("Failed to connect to OBS WebSocket (port 4455): {}", e);
                eprintln!("Make sure OBS is running and WebSocket Server is enabled:");
                eprintln!("  Tools → WebSocket Server Settings → Enable WebSocket Server");
                None
            }
        }
    };

    match action {
        ObsAction::Status => {
            if let Some(client) = connect.await {
                match client.streaming().status().await {
                    Ok(status) => {
                        println!("=== OBS Status ===");
                        println!("  Streaming: {}", if status.active { "YES" } else { "no" });
                    }
                    Err(e) => eprintln!("Failed to get stream status: {}", e),
                }
            }
        }

        ObsAction::StartStream => {
            if let Some(client) = connect.await {
                match client.streaming().start().await {
                    Ok(_) => println!("OBS streaming started"),
                    Err(e) => eprintln!("Failed to start stream: {}", e),
                }
            }
        }

        ObsAction::StopStream => {
            if let Some(client) = connect.await {
                match client.streaming().stop().await {
                    Ok(_) => println!("OBS streaming stopped"),
                    Err(e) => eprintln!("Failed to stop stream: {}", e),
                }
            }
        }

        ObsAction::Info => {
            if let Some(client) = connect.await {
                println!("=== OBS Info ===");

                // Stream status
                match client.streaming().status().await {
                    Ok(status) => {
                        println!("  Streaming: {}", if status.active { "YES" } else { "no" });
                    }
                    Err(e) => eprintln!("  Stream status error: {}", e),
                }

                // Current scene
                match client.scenes().current_program_scene().await {
                    Ok(scene) => println!("  Current scene: {:?}", scene),
                    Err(e) => eprintln!("  Scene error: {}", e),
                }
            }
        }
    }
}

// ─── Main ──────────────────────────────────────────────

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    init_logging(&cli.log_level);

    match cli.command {
        Commands::Status => cmd_status(),
        Commands::Serve { port } => {
            println!("Starting RTMP server on port {}...", port);
            println!("(Standalone serve mode coming soon — use 'bun start' for now)");
        }
        Commands::Segment { action } => cmd_segment(action),
        Commands::Logs { action } => cmd_logs(action),
        Commands::Screenshot { output, fullscreen } => cmd_screenshot(&output, fullscreen),
        Commands::SelfTest => cmd_self_test(),
        Commands::IntegrationTest => cmd_integration_test(),
        Commands::SmokeTest => cmd_smoke_test(),
        Commands::Obs { action, password } => cmd_obs(action, password).await,
        Commands::Doctor => cmd_doctor(),
    }
}
