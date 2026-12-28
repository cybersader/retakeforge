---
title: DX Scripts Reference
description: Package.json scripts for RetakeForge development, builds, docs, CLI testing, and E2E.
---

All scripts are run with `bun run <script>`. Both Bun and Node.js 22+ (with `npm` and `npx`) are required because Tauri build hooks invoke `npm` while test and verification scripts invoke `bun`.

## App Development

| Command | Description |
|---------|-------------|
| `bun run setup` | Check prerequisites, install dependencies, and install Git hooks |
| `bun start` | Run the app with frontend HMR; manually restart after Rust/Tauri changes |
| `bun run verify:fast` | Startup contracts, TypeScript checks, and Bun unit tests |
| `bun run build` | Type-check and build the frontend bundle |
| `bun run check` | Type-check Rust code (~10 to 20s) |
| `bun run test` | Run Rust unit tests |
| `bun run build:rust` | Build Rust backend only (no frontend) |
| `bun run tauri:dev` | Same as `bun start` |
| `bun run tauri:build` | Full production build with installer |
| `bun run logs` | Tail log file in real-time (Windows PowerShell only; use `bun run cli:logs` on Linux/macOS) |
| `bun run debug` | Generate `debug-dump.txt` for sharing (Windows PowerShell only) |

`bun start` and `bun run tauri:dev` both use `tauri dev --no-watch`. Vite continues to provide frontend HMR. Rust, Cargo, and Tauri configuration changes require one manual restart after any active compile finishes; watcher-enabled bare `tauri dev` is not a supported project workflow.

## Documentation

On a fresh clone, install docs-site dependencies once with `cd docs-site && bun install`.

| Command | Description |
|---------|-------------|
| `bun run docs` | Interactive docs menu |
| `bun run docs:dev` | Dev server with hot reload |
| `bun run docs:build` | Build static site |
| `bun run docs:share:cloudflare` | Share via Cloudflare Tunnel |

## CLI Testing

| Command | Description |
|---------|-------------|
| `bun run cli:selftest` | Quick self-test of all backend operations |
| `bun run cli:doctor` | Check prerequisites (Rust, FFmpeg, Bun, ports) |
| `bun run cli:status` | Port status, OBS detection, log locations |
| `bun run cli:logs` | Parse recent logs (filterable, JSON output) |
| `bun run cli:screenshot` | Capture screen (platform-specific) |
| `bun run cli:obs` | Check OBS streaming status |
| `bun run cli:obs:start` | Start streaming in OBS |
| `bun run cli:obs:stop` | Stop streaming in OBS |
| `bun run cli:build` | Build release CLI binary |

:::note
OBS commands require OBS WebSocket enabled: **Tools > WebSocket Server Settings** in OBS.
:::

## Follow a local fault

`bun run cli:logs --replay` shows Replay. Omit `--replay` for the recording editor. The Linux RPM and DEB packages install `/usr/bin/retakeforge-cli`. Use `retakeforge-cli logs tail` with the same options. `logs info` lists the files. `logs clean` removes older daily files for both programs. `logs package` selects Studio files unless you explicitly select Replay with `--replay`. The CLI looks for `replay.log.YYYY-MM-DD` and `retakeforge.log.YYYY-MM-DD` in these locations:

- `RETAKEFORGE_LOG_DIR` overrides all other locations.
- A development launch uses `logs` at the project root, even when started inside `src-tauri`.
- Installed programs use `com.retakeforge.app/logs` under `$XDG_DATA_HOME` (default `~/.local/share`), `%APPDATA%` or `~/Library/Application Support`.

When Replay says “Video from OBS cannot arrive, because another program uses its connection (port 1935). Close that program.”, look for `event=obs_bind` with `code=AddrInUse` and `port=1935`. The `at` field points to the socket bind in `server.rs`. Use `bun run cli:logs --run RUN_ID` with that line's `run` value. A later `event=obs_listen` in the same run means the port became available again. If it never appears, check which other program is listening. The log cannot name that program.

UTC timestamps end in `Z`. `mono_us` counts microseconds since logging started. The `clock_sync` event pairs that clock with the flight recorder's `node_us`. Use `session` and `camera` to narrow the run, then `save` to match a press to `save_committed` or `save_failed`. Save aliases change at every launch.

For more detail on camera discovery, put `info,retakeforge::capture=debug` in `log-filter` beside the files and restart Replay. The first nonempty line that does not start with `#` applies. A valid `RUST_LOG` takes precedence. Remove the directive after testing. Each program keeps 14 daily files by default. Replay stops near 20 MB per day. Studio applies that cap only with the default filter. A full queue drops lines rather than waiting. Logs stay local and are excluded from `.rfbug` reports. The recording editor can log private paths and project names, so do not post its raw files.

## E2E Testing

| Command | Description |
|---------|-------------|
| `bun run e2e` | Run the WebdriverIO E2E suite (currently configured for Windows) |
| `bun run e2e:build` | Build binary with bundled frontend |
| `bun run e2e:setup` | One-time install of `tauri-driver` |

:::caution
The E2E binary must be built with `--features custom-protocol` to embed the frontend. The dev binary loads from `localhost:5173`, which will not exist during E2E runs. Always use `bun run e2e:build` first.
:::

## Alternative: just

If you have [just](https://just.systems) installed, shorter aliases are available:

```bash
just dev       # bun start
just test      # bun run test
just check     # bun run check
just docs-dev  # cd docs-site && bun x astro dev (use just docs for the interactive menu)
just e2e       # bun run e2e
```

Run `just --list` for the full list of commands.
