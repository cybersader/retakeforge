---
title: Installation
description: Install RetakeForge and its prerequisites on Windows, macOS, or Linux.
---

Setting up RetakeForge Replay? Start at [RetakeForge Replay](../replay/index.mdx) or use the [Setup Planner](../replay/setup.mdx) to check your gear and estimate costs before installing.

## Download Prebuilt Installers (Alpha)

Download the latest alpha build (`v0.1.0-alpha.9` or newer) from [GitHub Releases](https://github.com/cybersader/retakeforge/releases). See [Alpha & Pilot Testing](../early-access.md) for current platform caveats and what still needs physical hardware qualification.

| OS | Artifact | Notes |
|----|----------|-------|
| Windows | `RetakeForge_<version>_x64-setup.exe` | 64-bit NSIS installer |
| macOS (Apple Silicon) | `RetakeForge_<version>_aarch64.dmg` | Apple Silicon only for now; Intel Mac builds are not published yet |
| Fedora | `RetakeForge_<version>_x86_64.rpm` | Installs the video decoders from Fedora's repositories |
| Ubuntu, Debian | `RetakeForge_<version>_amd64.deb` | Installs the video decoders from your distribution |
| Other Linux | `RetakeForge_<version>_amd64.AppImage` | Includes the video decoders |

Default installers include the experimental pure-Rust ArtCraft media backend, which compiles in H.264 and AAC decoders (`craft-video` and `craft-audio`). They do not bundle the FFmpeg program or OBS Studio, and they leave out optional direct computer-to-computer transfer (`remote-share-iroh`).

## Two launchers, one install

One installed app provides two separate launchers. They open in their own windows and can be started independently.

| Launcher | Use it for | Command-line option |
|----|----|----|
| **RetakeForge** | Recording with OBS, retakes, and export | `--launcher studio` (the default) |
| **RetakeForge Replay** | Live Delay, temporary Look-Back, and local Save (Save is Linux only for now) | `--launcher replay` |

The `studio` option keeps its original slug so existing shortcuts continue to work. The Linux `.rpm` and `.deb` add both to your app menu. If your system shows only one RetakeForge shortcut after installation, start Replay by adding `--launcher replay` to the command.

### Where Replay keeps saved clips

Saving clips works on Linux only for now. Replay creates these private folders when it first needs them:

| What | Folder | To choose another folder |
|----|----|----|
| Saved clips | `~/.local/share/retakeforge/dvr-library` | `RETAKEFORGE_DVR_LIBRARY_DIR` |
| Exported copies | `~/.local/share/retakeforge/exports` | `RETAKEFORGE_DVR_EXPORT_DIR` |

If `XDG_DATA_HOME` is set, both folders are inside it instead. A folder you choose must be a full path on a permanent drive. Replay refuses temporary folders and paths that contain links, and says why on screen.

## Where to find the logs

RetakeForge writes one log file per day, named `retakeforge.log.YYYY-MM-DD`. A log helps when you [report a problem](https://github.com/cybersader/retakeforge/issues). Remove names, folder paths and stream keys before you share one.

| System | Folder |
|----|----|
| Linux | `~/.local/share/com.retakeforge.app/logs` |
| Windows | `%APPDATA%\com.retakeforge.app\logs` |
| macOS | `~/Library/Application Support/com.retakeforge.app/logs` |
| Any system, running from source | `logs/` in the source folder |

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

RetakeForge needs H.264 and AAC decoders to play video. The `.rpm` and `.deb` install them from your distribution, and the AppImage includes its own. Prefer the `.rpm` or `.deb` where you can, because your system then keeps the decoders up to date.

**Fedora** (each release is checked on Fedora 44):

```bash
sudo dnf install ./RetakeForge_*_x86_64.rpm
```

Fedora's main repository has no working H.264 decoder of its own. The `.rpm` therefore installs `openh264` from Cisco's `fedora-cisco-openh264` repository, which Fedora sets up and turns on by default, together with `gstreamer1-plugin-openh264`, `gstreamer1-plugins-good` and `gstreamer1-plugins-bad-free`. You do not need RPM Fusion. If `dnf` says that nothing provides `openh264`, turn that repository back on and try again:

```bash
sudo dnf config-manager setopt fedora-cisco-openh264.enabled=1
```

**Ubuntu and Debian** (each release is checked on Ubuntu 24.04):

```bash
sudo apt install ./RetakeForge_*_amd64.deb
```

This also installs `gstreamer1.0-libav`, which decodes H.264 and AAC, and the GStreamer plugins that show the video. On Ubuntu they come from the `universe` repository, which is on by default.

**Other distributions** can use the AppImage (each release is checked on Fedora 44 and Ubuntu 24.04):

```bash
chmod +x RetakeForge_*_amd64.AppImage
./RetakeForge_*_amd64.AppImage
```

It uses your system's graphics drivers, X11 (or XWayland) and fonts. If it closes right away and says that it cannot open `libGLESv2.so.2`, install that library, for example with `sudo dnf install libglvnd-gles` on a minimal Fedora system.

The AppImage includes GStreamer and a small part of FFmpeg that can only decode H.264 and AAC. For MP4 export and Direct Capture you still need the FFmpeg program from your distribution. To see everything it includes, with licences and links to the source code, run `./RetakeForge_*_amd64.AppImage --appimage-extract` and open `squashfs-root/usr/share/doc/retakeforge/bundled/BUNDLED_SOFTWARE.txt`.

:::note
In AppImages up to `v0.1.0-alpha.7`, video did not play on Fedora and similar systems, and MP4 export could fail there. Update to a newer version.
:::

## Updates

In-app updates are off by default. If you choose the Alpha channel in update settings, RetakeForge checks for a new version only when you select **Check now**, and it verifies the Minisign signature before staging the file. On Linux, in-app updates deliver the AppImage, which can replace itself and keeps the previous version as a backup. If you installed the `.rpm` or `.deb`, download the newer package from GitHub Releases and install it with the same command instead. On Windows and macOS, close RetakeForge and run the verified file it staged.

See [Signed alpha updates](../early-access.md#signed-alpha-updates) for GitHub Releases, venue mirror, and offline USB options.

## Runtime Requirements (Required for Prebuilt Installers and Source Builds)

Prebuilt installers do not bundle FFmpeg or OBS Studio. Install both before recording or exporting:

- **FFmpeg:** Required on your system `PATH` for default MP4 export, thumbnails, and Replay Direct Capture.
  - **Windows:** `winget install ffmpeg` (restart your terminal afterward, or download from [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) and add it to `PATH`).
  - **macOS:** `brew install ffmpeg`
  - **Debian/Ubuntu:** `sudo apt install ffmpeg`
  - **Fedora:** `sudo dnf install ffmpeg-free`, or `ffmpeg` if you use RPM Fusion
- **OBS Studio (28+):** Download from [obsproject.com](https://obsproject.com). Required for RetakeForge Creator Mode, optional for RetakeForge Replay.

## Prerequisites (Building from Source)

Skip this section if you installed a prebuilt release above. You need these tools only to compile RetakeForge from source:

- **Rust (1.82+ stable):** Install from [rustup.rs](https://rustup.rs) and restart your terminal. On Windows, run `rustup-init.exe`. On macOS and Linux, run `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`.
- **Bun and Node.js 22+ (with npm):** Install both [bun.sh](https://bun.sh) (`winget install Oven-sh.Bun` on Windows, `curl -fsSL https://bun.sh/install | bash` elsewhere) and [nodejs.org](https://nodejs.org). Current Tauri build hooks and repository scripts invoke `bun`, `node`, `npm`, and `npx`.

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
