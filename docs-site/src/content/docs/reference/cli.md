---
title: CLI Reference
description: Command reference for the RetakeForge CLI testing tool.
---

RetakeForge includes a standalone CLI for testing backend operations without the GUI. It is useful for scripting, CI, and automated backend checks.

## Quick Commands

```bash
bun run cli:selftest     # Self-test all backend operations
bun run cli:doctor       # Check prerequisites (Rust, FFmpeg, Bun, ports)
bun run cli:status       # Port status, OBS detection, log locations
bun run cli:logs         # Parse recent logs
bun run cli:screenshot   # Capture screen
```

## Segments

```bash
bun run cli -- segment create "My Intro"    # Create a segment
bun run cli -- segment list                 # List segments + takes
```

## Logs

```bash
bun run cli -- logs tail -n 20               # Last 20 log lines
bun run cli -- logs tail --filter "GOP"      # Filter by keyword
bun run cli -- logs tail --json              # Machine-parseable output
```

## OBS Control

Requires OBS WebSocket enabled (**Tools > WebSocket Server Settings** in OBS).

```bash
bun run cli:obs            # Check OBS streaming status
bun run cli:obs:start      # Start streaming in OBS
bun run cli:obs:stop       # Stop streaming in OBS
bun run cli -- obs info    # Streaming status and current scene name
```

## Build Release Binary

For faster repeated runs, build a release binary:

```bash
bun run cli:build
# Binary at: src-tauri/target/release/retakeforge-cli
```

## Development Commands

These are shorthand scripts defined in `package.json`:

| Command | Description |
|---------|-------------|
| `bun run check` | Type-check Rust code (~10-20s) |
| `bun run test` | Run Rust unit tests |
| `bun start` | Frontend HMR; manual restart for Rust/Tauri changes |
| `bun run build:rust` | Build Rust only (no frontend) |
| `bun run tauri:build` | Full production build with installer |
| `bun run logs` | Tail log file in real-time (Windows PowerShell only; use `bun run cli:logs` on Linux/macOS) |
| `bun run debug` | Generate `debug-dump.txt` for sharing (Windows PowerShell only) |
