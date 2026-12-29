---
title: CLI Reference
description: Command reference for the RetakeForge CLI testing tool and repository scripts.
---

RetakeForge includes a standalone CLI binary (`retakeforge-cli`) for checking prerequisites, reading logs, controlling OBS, and testing backend operations without starting the desktop GUI.

## Quick Commands

```bash
bun run cli:selftest       # Self-test core backend operations
bun run cli:integration    # Run multi-step segment and take workflow tests
bun run cli:smoke          # Check if a running RetakeForge instance is healthy
bun run cli:doctor         # Check prerequisites (Rust, Bun, FFmpeg, port 1935, logs)
bun run cli:status         # Port status, OBS detection, and log locations
bun run cli:logs           # Tail recent Studio logs
bun run cli:screenshot     # Capture the app window (or full screen)
```

## Segments (In-Memory Testing Only)

Every `segment` command starts a fresh, empty in-memory session and does not read or edit saved project files on disk:

```bash
bun run cli -- segment create "My Intro"    # Create a segment in a fresh in-memory session
bun run cli -- segment list                 # Show segments in that fresh session (empty by itself)
```

To exercise multi-step segment, retry, and take-state flows, run `bun run cli:integration`.

## Logs

```bash
bun run cli -- logs tail -n 20               # Last 20 Studio log lines
bun run cli -- logs tail --replay -n 20      # Last 20 Replay log lines
bun run cli -- logs tail --filter "GOP"      # Filter by substring
bun run cli -- logs tail --errors            # Show warnings and errors only
bun run cli -- logs tail --json              # Machine-parseable output
bun run cli:logs:info                        # Show log file locations and sizes
bun run cli:logs:package                     # Package Studio logs (add -- --replay for Replay)
bun run cli:logs:clean                       # Delete daily log files older than today
```

## OBS Control

Requires OBS WebSocket enabled (**Tools > WebSocket Server Settings** in OBS). Because OBS turns authentication on by default, pass `--password <password>` (or set `OBS_WS_PASSWORD` in your environment) when authentication is enabled:

```bash
bun run cli:obs                          # Check OBS streaming status
bun run cli:obs:start                    # Start streaming in OBS
bun run cli:obs:stop                     # Stop streaming in OBS
bun run cli -- obs info                  # Streaming status and current scene name
bun run cli -- obs --password "..." info # Authenticate with OBS WebSocket password
```

## Build Release CLI Binary

For faster repeated runs without recompiling, build the release CLI binary:

```bash
bun run cli:build
# Binary at: src-tauri/target/release/retakeforge-cli (retakeforge-cli.exe on Windows)
```

## Development Commands

These shorthand scripts are defined in `package.json`:

| Command | Description |
|---------|-------------|
| `bun run verify:fast` | Run startup contract, TypeScript checks, test typecheck, and Bun unit tests |
| `bun run check` | Type-check Rust code (`cargo check`) |
| `bun run check:rust` | Type-check all Rust targets with `--locked` |
| `bun run test` | Run Rust unit tests (`cargo test --all-targets`) |
| `bun run test:rust` | Run locked Rust tests (`cargo test --locked --all-targets`) |
| `bun start` | Start Tauri dev app with frontend HMR; restart manually after Rust changes |
| `bun run build:rust` | Build Rust backend only (no frontend) |
| `bun run tauri:build` | Full production build with installers via `scripts/tauri-release-build.mjs` |
| `bun run logs` | Tail log file in real time (Windows PowerShell only; use `bun run cli:logs` on Linux and macOS) |
| `bun run debug` | Generate `debug-dump.txt` for sharing (Windows PowerShell only) |
