# RetakeForge

One local recording and curation engine so you decide what matters while the moment happens. Less post, more publish.

RetakeForge ships one desktop binary supporting two launchers built on the same non-destructive, codec-copy recording engine (Rust, Tauri 2, and SolidJS):

- **RetakeForge** (creator recorder with OBS Studio): rewind during a live recording session, keep every take without overwriting earlier attempts, place markers, and export a seamless MP4 file with chapter metadata and zero re-encoding.
- **RetakeForge Replay** (sport-agnostic delayed TV playback): run hands-free Live Delay, temporary Look-Back, slow motion, and keyframe browsing locally with no cloud account or internet connection required. Watching a replay never saves a clip unless you choose Save. Optional Domain Packs (such as Diving Forge) add specialist fields and interchange on top of the shared recorder.

## Status: What Works Today vs. In Progress

**Working today (alpha):**
- Creator Mode capture from OBS over local RTMP (`127.0.0.1:1935`), keyframe-aligned rewind and pause/resume, Segment and Take organization, marker taxonomy, and codec-copy MP4 export with chapter metadata on Linux, Windows, and macOS.
- One binary supporting separate RetakeForge (`--launcher studio`, default) and RetakeForge Replay (`--launcher replay`) desktop profiles with independent windows and single-instance locks. If your installer creates only one OS shortcut, pass `--launcher replay` to open Replay.
- Local Replay software for Live Delay and temporary Look-Back.
- On Linux only for now: saving clips in Replay, Private Review of saved clips, non-destructive GOP-aligned trim, and optional Diving Forge Domain Pack metadata. On Windows and macOS, Replay says that saving is not available there yet. Updates and phone pairing are still in the menu.
- Opt-in Minisign-verified alpha updates (disabled by default; supports GitHub Releases, local venue mirrors, or offline USB bundles) and opt-in end-to-end encrypted Remote Clip Sharing (defaults to Local only).

**In progress and not yet hardware-qualified:**
- Physical wired HDMI delay accuracy testing (12-second and 45-second optical timing) on Linux, Windows, and macOS.
- Physical hardware verification of Direct Camera capture, hardware H.264 encoders, and display-privacy mirror checks on Windows and macOS (automated tests use synthetic video and mock outputs; only Linux V4L2 camera probing has been run with a physical USB camera, and Direct Capture currently records video with silent synthetic audio rather than microphone audio).
- Real two-computer testing of Remote Clip Sharing (pairing, encrypted mailbox transfer, and revocation have only been tested in automated single-machine checks).
- Direct peer clip transfer (`remote-share-iroh`) is strictly opt-in at compile time and is not included in the default published installers.
- Code signing for Windows SmartScreen and Apple Gatekeeper (alpha installers are currently unsigned; see First-Launch Warnings below).

## OBS Settings for Live Delay

Live Delay plays the OBS stream without re-encoding it, so the stream has to match these settings exactly:

| Setting | Required | Refused |
|---------|----------|---------|
| Frame rate | 30 or 29.97 fps | 60 fps |
| Keyframe interval | 1 second | 2 seconds |
| B-frames | 0 | Any |
| Audio | 48 kHz stereo AAC | 44.1 kHz |

If the format does not fit, Replay names the problem and lists these settings on screen. Send OBS to `rtmp://localhost:1935/live`.

## Where Replay Keeps Saved Clips (Linux)

Saved clips go to `~/.local/share/retakeforge/dvr-library`, and exported copies go to `~/.local/share/retakeforge/exports`. If `XDG_DATA_HOME` is set, both folders are inside it instead. To use other folders, set `RETAKEFORGE_DVR_LIBRARY_DIR` and `RETAKEFORGE_DVR_EXPORT_DIR` to full paths. Replay refuses temporary folders and paths that contain links, and says why on screen.

## Prebuilt Alpha Installers

Download alpha builds from [GitHub Releases](https://github.com/cybersader/retakeforge/releases):

| OS | Artifact | Notes |
|----|----------|-------|
| Windows | `RetakeForge_<version>_x64-setup.exe` | 64-bit NSIS installer |
| macOS (Apple Silicon) | `RetakeForge_<version>_aarch64.dmg` | Apple Silicon only; Intel Mac builds are not published yet |
| Fedora | `RetakeForge_<version>_x86_64.rpm` | Installs the video decoders from Fedora's repositories |
| Ubuntu, Debian | `RetakeForge_<version>_amd64.deb` | Installs the video decoders from your distribution |
| Other Linux | `RetakeForge_<version>_amd64.AppImage` | Includes the video decoders |

**Linux video playback:** The `.rpm` and `.deb` also install the H.264 and AAC decoders that Replay and video previews need. The AppImage includes its own. The `.rpm` and `.deb` also add separate RetakeForge and RetakeForge Replay entries to your app menu.

Default installers include the experimental pure-Rust ArtCraft media backend, which compiles in the `craft-media` MP4 writer and H.264 and AAC decoders (`craft-video` and `craft-audio`). Installers do not bundle the FFmpeg program or OBS Studio; install those separately under Runtime Requirements below.

**First-launch warnings (unsigned installers):** Alpha installers are not yet signed with Windows Authenticode or Apple Developer ID certificates, so Windows SmartScreen and macOS Gatekeeper will warn on first launch. In-app update packages are separately signed with Minisign and verified before staging. See [docs-site/src/content/docs/getting-started/installation.md](docs-site/src/content/docs/getting-started/installation.md) for OS-specific first-launch steps.

## Tech Stack

| Layer | Technology |
|-------|------------|
| Backend | Rust + Tauri 2.x |
| Frontend | SolidJS + TypeScript |
| Styling | Tailwind CSS v4 (semantic design tokens) |
| Video | RTMP ingestion (`rml_rtmp`) + FFmpeg remux (codec copy) |
| Package manager | Bun and Node.js 22+ (with npm) |

For architecture and product principles, see [knowledge-base/03-reference/first-principles.md](knowledge-base/03-reference/first-principles.md), [knowledge-base/03-reference/terminology.md](knowledge-base/03-reference/terminology.md), [knowledge-base/03-reference/anti-patterns.md](knowledge-base/03-reference/anti-patterns.md), and [docs-site/src/content/docs/architecture/overview.md](docs-site/src/content/docs/architecture/overview.md).

**Documentation site:** The Astro Starlight documentation lives in `docs-site/`. On a fresh clone, install its dependencies once with `cd docs-site && bun install`, then run `cd docs-site && bun run dev` for a local preview or `cd docs-site && bun run build` to produce static HTML.

## Runtime Requirements (All Users)

Prebuilt installers do not bundle FFmpeg or OBS Studio.

### FFmpeg (Required for default export, thumbnails, and Replay Direct Capture)

- **Windows:** `winget install ffmpeg` (restart your terminal afterward)
- **macOS:** `brew install ffmpeg`
- **Debian/Ubuntu:** `sudo apt install ffmpeg`
- **Fedora:** `sudo dnf install ffmpeg-free`, or `ffmpeg` if you use RPM Fusion

### OBS Studio (Required for Creator Mode; optional for Replay)

Download OBS Studio 28 or newer from [obsproject.com](https://obsproject.com/).

## Prerequisites (Building from Source)

### 1. Rust 1.82+ (Stable, Required)

- **Windows:** Download from [rustup.rs](https://rustup.rs/), run `rustup-init.exe`, and restart your terminal. Also install Visual Studio Build Tools with the C++ desktop workload.
- **macOS:** Install Xcode Command Line Tools (`xcode-select --install`) and Rust via `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`.
- **Linux:** Install Rust from [rustup.rs](https://rustup.rs/) plus native Tauri libraries (including `patchelf` for AppImage builds):
  - **Debian/Ubuntu:** `sudo apt install libwebkit2gtk-4.1-dev build-essential libssl-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev patchelf pkg-config`
  - **Fedora:** `sudo dnf install webkit2gtk4.1-devel gtk3-devel openssl-devel libayatana-appindicator-gtk3-devel librsvg2-devel patchelf gcc gcc-c++ make pkgconf-pkg-config`

### 2. Bun and Node.js 22+ (Both Required for Source Scripts)

- **Bun:** `curl -fsSL https://bun.sh/install | bash` (or `winget install Oven-sh.Bun` on Windows).
- **Node.js 22+ (with npm and npx):** Download from [nodejs.org](https://nodejs.org/). Tauri's `beforeDevCommand` and `beforeBuildCommand` call `npm`, and several repository scripts call `node` and `npx`, while unit tests, UI suites, and `docs-site/` call `bun`.

### 3. AppImage Release Build (Optional)

`bun run tauri:build` leaves an AppImage without video decoders. The release build finishes it on Ubuntu 22.04 with the scripts in `scripts/appimage/`. The exact steps are in `.github/actions/build-release-target/action.yml`.

## Quick Start

```bash
git clone https://github.com/cybersader/retakeforge.git
cd retakeforge
bun install
bun start
```

The first run takes 3 to 5 minutes while Rust compiles dependencies. Subsequent runs are much faster.

## Available Scripts

| Script | Description |
|--------|-------------|
| `bun start` | Run the desktop app with frontend HMR; manual Rust restart |
| `bun run verify:fast` | Run startup contracts, TypeScript checks, and Bun unit tests |
| `bun run build` | Type-check and build the frontend bundle |
| `bun run check` | Quick Rust compile check (no binary) |
| `bun run test` | Run Rust unit tests |
| `bun run tauri:build` | Build production installers |
| `bun run cli:doctor` | Check prerequisites and local ports |
| `bun run cli:selftest` | Run backend self-tests without the GUI |
| `bun run docs:dev` | Preview the Astro Starlight docs site locally |
| `bun run setup` | Check prerequisites, install dependencies, and install Git hooks |

## OBS Setup (Creator Mode)

1. Open OBS Studio and go to **Settings > Stream**.
2. Set Service to **Custom...**, Server to `rtmp://localhost:1935/live`, and Stream Key to any value (for example `retake`).
3. Go to **Settings > Output** (Output Mode: **Advanced**) and configure your encoder for clean keyframe boundaries:
   - **NVENC:** Keyframe Interval **1** second, B-Frames **0**, Look-ahead **unchecked**.
   - **x264:** Keyframe Interval **1** second, x264 Options `bframes=0` (or Tune `zerolatency`).

Because RetakeForge exports by codec copy without re-encoding, cuts and rewinds snap to keyframe boundaries. Setting a 1-second keyframe interval and zero B-frames keeps edit boundaries clean and minimizes lost footage on pause.

## Development Workflow

`bun start` intentionally uses Tauri's `--no-watch` mode. Frontend edits still update immediately through frontend HMR. After changing Rust source files, `Cargo.toml`, or Tauri configuration, let any active compile finish, stop the foreground run, and manually restart `bun start` once. Avoid bare watcher-enabled `tauri dev`, which can leave compiler or linker child processes running on Linux when a rebuild is interrupted.

Logs write to the console and daily files (`retakeforge.log.YYYY-MM-DD`) under `logs/` when running from a source checkout, or under your per-user app data folder (`~/.local/share/com.retakeforge.app/logs` on Linux, `%APPDATA%\com.retakeforge.app\logs` on Windows, or `~/Library/Application Support/com.retakeforge.app/logs` on macOS) when launched from an installed package. Control verbosity with `RUST_LOG` (for example `RUST_LOG=retakeforge=debug bun start`). See `scripts/log-filter.example` for targeted directives.

### Media Backends

In the desktop app, open **Settings > Media backend** to choose how MP4 exports and keyframe thumbnails are produced:

- **FFmpeg program (default):** Uses `ffmpeg` on `PATH` for remuxing and thumbnails.
- **ArtCraft (Experimental):** Pure-Rust experimental media backend included in default builds (compiled with the `craft-media` MP4 writer and `craft-video` H.264 and `craft-audio` AAC decoders), with automatic validation and fallback to FFmpeg if checks fail.
- **FFmpeg built in (`media-libav`):** Opt-in local Linux developer build via `bun run tauri:dev:libav`. Release builds reject `media-libav`.

## Project Structure

```text
retakeforge/
├── src/                 # Frontend (SolidJS + TypeScript)
├── src-tauri/           # Backend (Rust + Tauri 2)
├── docs-site/           # Public documentation site (Astro Starlight)
├── knowledge-base/      # Core product principles, terminology, and anti-patterns
├── scripts/             # Build, verification, and unit test scripts
├── e2e/                 # WebdriverIO end-to-end tests (currently Windows Edge WebView2)
└── package.json
```

## Contributing and Security

- Read [CONTRIBUTING.md](CONTRIBUTING.md) for setup, testing gates, and pull request guidelines.
- Report security issues privately using the process in [SECURITY.md](SECURITY.md).

## License and Legal Information

### License

RetakeForge is licensed under the [GNU Affero General Public License v3.0 or later](LICENSE) (SPDX: `AGPL-3.0-or-later`). Third-party software, font, and icon notices are listed in [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).

This means you are free to use, modify, and distribute RetakeForge, provided that:
- Any modifications you distribute must also be released under AGPL-3.0-or-later
- If you run a modified version as a network service, you must make your source code available to users of that service
- You include the original copyright notice and license

### Contributing

Contributions are accepted under the same license, AGPL-3.0-or-later. There is no separate contributor agreement to sign, and you keep the copyright to your work.

### Disclaimer

RetakeForge is an independent project. It has no affiliation with, endorsement by, or sponsorship from OBS Studio, Streamlabs, or any other streaming software vendor. OBS Studio is a trademark of the OBS Project.
