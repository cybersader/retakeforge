---
title: Developer Setup
description: Set up a local development environment for RetakeForge, including prerequisites, build steps, and workflow tips.
---

## Prerequisites

- **Rust (1.82+ stable):** Install from [rustup.rs](https://rustup.rs) and restart your terminal.
- **Bun and Node.js 22+ (with npm):** Install both [bun.sh](https://bun.sh) and [nodejs.org](https://nodejs.org). Tauri hooks and repo scripts invoke both `bun` and `node`/`npm`/`npx`.
- **OBS Studio (28+):** Install from [obsproject.com](https://obsproject.com). Required for Creator Mode, optional for Replay.
- **FFmpeg:** Required on your system `PATH` for default video export and Direct Capture.

:::note
Windows users also need Visual Studio Build Tools with the C++ workload. WebView2 is pre-installed on Windows 10/11.
:::

## Clone and Install

```bash
git clone https://github.com/cybersader/retakeforge.git
cd retakeforge
bun install
```

:::caution
The first Rust build takes 3-5 minutes while compiling dependencies. Subsequent builds are fast (seconds for incremental changes).
:::

## Click-to-Launch Dev Mode

If you'd rather not type `bun start` every time, the repo ships double-clickable launchers at its root. They `cd` into the project dir and run `bun start`:

| Target | OS | File | How to use |
|---|---|---|---|
| App (Tauri + frontend) | Windows | `dev.bat` | Double-click. Pin shortcut for one-click access. |
| App | macOS | `dev.command` | Double-click in Finder. |
| App | Linux | `dev.sh` | `./dev.sh`, or wire to a `.desktop` file (template below). |
| **Docs site** (Astro Starlight dev server at `localhost:4321/`) | Windows | `dev-docs.bat` | Double-click. Pinnable. |
| **Docs site** | macOS | `dev-docs.command` | Double-click in Finder. |
| **Docs site** | Linux | `dev-docs.sh` | `./dev-docs.sh`. |

A terminal window opens showing build progress and app logs; close it to stop the foreground app run. These launchers keep frontend HMR active but intentionally disable Tauri's Rust watcher. After Rust, Cargo, or Tauri configuration changes, let any active compile finish, close the run, and manually restart it once.

### Linux `.desktop` template

Save as `~/.local/share/applications/retakeforge-dev.desktop`, then it appears in your app launcher:

```desktop
[Desktop Entry]
Name=RetakeForge (dev)
Comment=Launch RetakeForge in dev mode
Exec=bash -c "cd /absolute/path/to/retakeforge && bun start"
Type=Application
Terminal=true
Icon=
Categories=Development;
```

Replace `/absolute/path/to/retakeforge` with your local checkout path.

## Two-Terminal Workflow

The recommended dev setup uses two terminals side by side (or one launcher + one log tail):

| Terminal | Command | Purpose |
|----------|---------|---------|
| 1 | `bun start` (or click `dev.bat` / `dev.command` / `dev.sh`) | Run the app with frontend HMR; manually restart after Rust/Tauri changes |
| 2 | `bun run cli:logs` (or `bun run logs` on Windows) | Inspect recent logs |

## Quick Iteration Cycle

```bash
# 1. Edit code
# 2. Type-check (fast, no full build)
bun run check
# 3. Run unit tests
bun run test
# 4. Launch the app
bun start
```

## Log Levels

Control verbosity with the `RUST_LOG` environment variable:

```bash
RUST_LOG=debug bun start              # Everything
RUST_LOG=info bun start               # Default
RUST_LOG=retakeforge=debug bun start  # Only RetakeForge debug logs
```

Logs write to the console and daily files (`retakeforge.log.YYYY-MM-DD`) under `logs/` when launched from a repository checkout, or inside your per-user `com.retakeforge.app/logs` data folder when running an installed package. See [where to find the logs](../getting-started/installation.md#where-to-find-the-logs) for the folder on each system, and `scripts/log-filter.example` for more targeted filters.

## Optional: finished AppImage

`bun run tauri:build` leaves an AppImage without video decoders. The release build finishes it on Ubuntu 22.04 with the scripts in `scripts/appimage/`. The exact steps are in `.github/actions/build-release-target/action.yml`.

## Optional: just

If you have [just](https://just.systems) installed, shorter aliases are available:

```bash
just dev    # bun start
just test   # bun run test
just check  # bun run check
```

Run `just --list` for all commands.
