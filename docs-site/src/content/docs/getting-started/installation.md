---
title: Installation
description: Install RetakeForge and its prerequisites on Windows, macOS, or Linux.
---

Setting up RetakeForge Replay? Start at [RetakeForge Replay](../replay/index.mdx) or use the [Setup Planner](../replay/setup.mdx) to check your gear and estimate costs before installing.

## Download Prebuilt Installers (Alpha)

Download the latest alpha build (`v0.1.0-alpha.6` or newer) from [GitHub Releases](https://github.com/cybersader/retakeforge/releases). See [Alpha & Pilot Testing](../early-access.md) for current platform caveats and what still needs physical hardware qualification.

| OS | Artifact | Notes |
|----|----------|-------|
| Windows | `RetakeForge_<version>_x64-setup.exe` | 64-bit NSIS installer |
| macOS (Apple Silicon) | `RetakeForge_<version>_aarch64.dmg` | Apple Silicon only for now; Intel Mac builds are not published yet |
| Linux | `RetakeForge_<version>_amd64.deb`, `RetakeForge_<version>_amd64.AppImage` | `.deb` for Debian/Ubuntu; `.AppImage` for other Linux distributions |

Default installers include the experimental pure-Rust ArtCraft media backend, which compiles in H.264 and AAC decoders (`craft-video` and `craft-audio`). They do not bundle FFmpeg or OBS Studio, and they leave out optional direct computer-to-computer transfer (`remote-share-iroh`).

## Two launchers, one install

One installed app provides two separate launchers. They open in their own windows and can be started independently.

| Launcher | Use it for | Command-line option |
|----|----|----|
| **RetakeForge** | Recording with OBS, retakes, and export | `--launcher studio` (the default) |
| **RetakeForge Replay** | Live Delay, temporary Look-Back, and local Save (Save is Linux only for now) | `--launcher replay` |

The `studio` option keeps its original slug so existing shortcuts continue to work. If your system shows only one RetakeForge shortcut after installation, start Replay by adding `--launcher replay` to the command.

### Where Replay keeps saved clips

Saving clips works on Linux only for now. Replay creates these private folders when it first needs them:

| What | Folder | To choose another folder |
|----|----|----|
| Saved clips | `~/.local/share/retakeforge/dvr-library` | `RETAKEFORGE_DVR_LIBRARY_DIR` |
| Exported copies | `~/.local/share/retakeforge/exports` | `RETAKEFORGE_DVR_EXPORT_DIR` |

If `XDG_DATA_HOME` is set, both folders are inside it instead. A folder you choose must be a full path on a permanent drive. Replay refuses temporary folders and paths that contain links, and says why on screen.

## First-Launch Warnings

RetakeForge alpha installers are **not yet code-signed for Windows or macOS**, so those systems show a warning the first time you launch the app. In-app alpha update files do carry a Minisign signature that RetakeForge checks before staging, but Windows and macOS do not use that signature for OS Gatekeeper or SmartScreen checks.

### Windows

SmartScreen will say "Windows protected your PC."

1. Click **More info**.
2. Click **Run anyway**.

This only happens on first launch.

### macOS

Gatekeeper will say "RetakeForge is damaged and can't be opened" or refuse to launch.

Open Terminal and run:

```bash
xattr -cr /Applications/RetakeForge.app
```

Then double-click the app normally. Alternatively, **right-click the app and choose Open** the first time and confirm the security prompt.

### Linux

`.AppImage` files need execute permission:

```bash
chmod +x RetakeForge_*_amd64.AppImage
./RetakeForge_*_amd64.AppImage
```

`.deb` files install via:

```bash
sudo dpkg -i RetakeForge_*_amd64.deb
sudo apt-get install -f    # if there are dependency complaints
```

## Updates

In-app updates are off by default. If you choose the Alpha channel in update settings, RetakeForge checks for a new version only when you select **Check now**, and it verifies the Minisign signature before staging the file. On Linux, the AppImage can replace itself and keeps the previous version as a backup. On other installs, close RetakeForge and run the verified file it staged.

See [Signed alpha updates](../early-access.md#signed-alpha-updates) for GitHub Releases, venue mirror, and offline USB options.

## Runtime Requirements (Required for Prebuilt Installers and Source Builds)

Prebuilt installers do not bundle FFmpeg or OBS Studio. Install both before recording or exporting:

- **FFmpeg:** Required on your system `PATH` for default MP4 export, thumbnails, and Replay Direct Capture.
  - **Windows:** `winget install ffmpeg` (restart your terminal afterward, or download from [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) and add it to `PATH`).
  - **macOS:** `brew install ffmpeg`
  - **Debian/Ubuntu:** `sudo apt install ffmpeg`
  - **Fedora:** `sudo dnf install ffmpeg`
- **OBS Studio (28+):** Download from [obsproject.com](https://obsproject.com). Required for RetakeForge Creator Mode, optional for RetakeForge Replay.

## Prerequisites (Building from Source)

Skip this section if you installed a prebuilt release above. You need these tools only to compile RetakeForge from source:

- **Rust (1.82+ stable):** Install from [rustup.rs](https://rustup.rs) and restart your terminal.
- **Bun and Node.js 22+ (with npm):** Install both [bun.sh](https://bun.sh) and [nodejs.org](https://nodejs.org). Current Tauri build hooks and repository scripts invoke `bun`, `node`, `npm`, and `npx`.

### Platform-specific build libraries

**Windows:** Visual Studio Build Tools with the C++ desktop workload. WebView2 is pre-installed on Windows 10 and 11.

**macOS:** `xcode-select --install`

**Linux (Debian/Ubuntu):**

```bash
sudo apt install build-essential libwebkit2gtk-4.1-dev libssl-dev libgtk-3-dev libayatana-appindicator3-dev librsvg2-dev patchelf pkg-config
```

**Linux (Fedora):**

```bash
sudo dnf install webkit2gtk4.1-devel gtk3-devel openssl-devel libayatana-appindicator-gtk3-devel librsvg2-devel patchelf gcc gcc-c++ make pkgconf-pkg-config
```

## Build from Source

```bash
git clone https://github.com/cybersader/retakeforge.git
cd retakeforge
bun install
bun start
```

:::note
The first Rust build takes 3 to 5 minutes while compiling dependencies. Subsequent builds are much faster.
:::

Both Bun and Node.js 22+ (with `npm` and `npx`) must be installed because Tauri build hooks call `npm` while test scripts call `bun`.

## Verify Installation

```bash
bun run verify:fast    # Fast frontend, TypeScript, and unit checks
bun run check          # Type-check Rust code
bun run test           # Run Rust unit tests
```

## Next Steps

- [Configure OBS for RetakeForge](./obs-setup.md)
- [Make your first recording](./first-recording.md)
