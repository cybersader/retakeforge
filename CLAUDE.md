# RetakeForge Contributor and Agent Guide

## Read First: Product Alignment

- `knowledge-base/03-reference/first-principles.md`: canonical architecture, UX, storage, network, and security rules.
- `knowledge-base/03-reference/terminology.md`: shared vocabulary for Creator Mode and RetakeForge Replay.
- `knowledge-base/03-reference/anti-patterns.md`: common design and engineering mistakes to avoid.

## Project Vision

**Less post, more publish.** RetakeForge lets creators capture from OBS Studio, rewind after a stumble, retake a passage, and export a clean cut without re-encoding. The desktop app uses Tauri 2, Rust, and SolidJS.

The same local engine powers **RetakeForge Replay**, an extensible, sport-agnostic DVR and live curation platform. Keep recording, playback, and curation sport-agnostic. Domain Packs such as Diving Forge supply specialist fields, views, and interchange without forking the recorder.

Always distinguish working code, automated tests, and physical hardware verification. On-device HDMI Live Delay, Save, and Private Review must work locally without internet, cloud accounts, or connected phones, while physical hardware qualification on real cameras and TVs is tracked honestly as separate work.

## Engineering Boundaries

### Capture, Editing, and Output
- **Media path:** OBS sends already-encoded H.264 + AAC over local RTMP (`rml_rtmp`, Tokio). A GOP builder groups frames with their keyframe into a bounded `VecDeque` ring buffer and durable project spool.
- **No re-encoding for cuts or export:** Codec copy requires cuts at decodable GOP/keyframe boundaries. Preserve AVC/AAC sequence headers and normalize timestamps at joins. Never promise frame-exact cuts.
- **Bounded memory and storage:** At 1080p30 and 8 Mbps, one feed is roughly 1 MB/s (60 MB/minute). Keep rings, caches, and queues bounded, and prioritize local ingest, Save, and HDMI playback over remote previews.
- **Creator model:** A Project orders Segments and Takes. Recording state is separate from keep-status (`Good`, `Alternative`, `Discarded`). Keep edits non-destructive and keep preview playback independent from ingest.
- **Replay model:** Live Delay follows a moving offset. Look-Back is temporary and never saves automatically. Saving a Take keeps it private; releasing or sharing requires explicit separate consent.
- **Media backends:** FFmpeg CLI is the default for MP4 remux and thumbnails. ArtCraft is an experimental pure-Rust backend included in default builds (with the `craft-media` MP4 writer and `craft-video` H.264 and `craft-audio` AAC decoders) with validation and fallback to FFmpeg. `media-libav` is a local Linux development option only and is rejected by release builds.
- **State changes:** Audit new `AppState` fields across pause, resume, `clear_buffer`, rewind, and reset. Avoid holding capture locks across slow I/O.

### OBS and Desktop Safety
- RTMP carries media; OBS WebSocket v5 (`obws`) is the separate optional control and status channel.
- Never run the app as root, store plaintext credentials in logs, or mutate live OBS configurations without explicit user action.
- Keep desktop privileges, camera permissions, and OBS controls separate.

## Setup and Verification

Prerequisites: Rust 1.82+ stable, Bun, Node.js 22+ (with npm and npx), platform Tauri build libraries (including `patchelf` on Linux for AppImage builds), and FFmpeg on `PATH`. Run `bun run prereqs` to check your environment and `bun run setup` for initial setup and Git hooks.

| Task | Command |
| --- | --- |
| Fast checks (no Rust build) | `bun run verify:fast` (startup contracts, TypeScript checks, Bun unit tests) |
| Full default-feature gate | `bun run verify:ci` (adds production Vite build and locked Cargo check/test) |
| Frontend dev / build | `bun run dev` / `bun run build` |
| Desktop dev | `bun start` or `bun run tauri:dev` |
| Rust check / test | `bun run check` / `bun run test` (or `bun run check:rust` / `bun run test:rust`) |
| Browser regression tests | `bun run sim:test`, `bun run verify:ui`, `bun run test:audio` |
| Native E2E (Windows) | `bun run e2e:setup`, `bun run e2e:build`, `bun run e2e` (`e2e/wdio.conf.ts` targets Windows Edge WebView2) |
| Docs site | `cd docs-site && bun install` (first time), then `bun run docs:dev` / `bun run docs:build` |
| Packaging | `bun run tauri:build:app` (unbundled) or `bun run tauri:build` (installers) |

**Dev startup discipline:** `bun start` and `bun run tauri:dev` intentionally run `tauri dev --no-watch` so Vite provides frontend HMR while avoiding orphaned Rust compiler or linker processes on Linux. After editing Rust, `Cargo.toml`, or Tauri config, let compilation finish, stop the foreground run, and manually restart `bun start` once. Never use bare watcher-enabled `tauri dev`.

## Code Map

- **Rust (`src-tauri/src/`):** `main.rs` setup and `AppState`, `launcher.rs` dual launchers, `commands.rs` and `project_commands.rs` IPC, `project_ops.rs`, `types/`, `edl.rs`, `storage.rs`, `rtmp/`, `video/`, `buffer/`, `spool.rs`, `cache.rs`, `stitcher/`, `media_backend/`, `delay/` (Replay), `remote_share/`, `updater/`, `obs_session/`, `obs_control.rs`, `transcription/`, and `diving/` (Domain Pack).
- **SolidJS (`src/`):** `index.tsx` boot, `components/AppFrame.tsx`, `components/modes/`, `components/delay/`, `state/projectStore.tsx`, `ipc/`, `lib/commands.tsx`, `lib/appearance.ts`, and semantic tokens in `styles.css`.

## Conventions

- Follow `cargo fmt` (`rustfmt`) and TypeScript checks. Prefer `Result` over panics.
- Use conventional commits (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`).
- Never bypass Git hooks (`--no-verify`), never add AI attribution or `Co-Authored-By` trailers, and never commit credentials, local home paths, or personal screenshots.
- Avoid em dashes and middle-dot separators in UI copy and documentation.
- Update `CHANGELOG.md` under `[Unreleased]` for user-facing code changes.
