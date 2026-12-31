---
title: Installation
description: Install RetakeForge and its prerequisites on Windows, macOS, or Linux.
---

Setting up RetakeForge Replay? Start at [RetakeForge Replay](../replay/index.mdx) or use the [Setup Planner](../replay/setup.mdx) to check your gear and estimate costs before installing.

## Download Prebuilt Installers (Alpha)

Download the latest alpha build (`v0.1.0-alpha.19` or newer) from [GitHub Releases](https://github.com/cybersader/retakeforge/releases). See [Alpha & Pilot Testing](../early-access.md) for current platform caveats and what still needs physical hardware qualification.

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
| **RetakeForge Replay** | Live Delay, temporary Look-Back, and local Save | `--launcher replay` |

The `studio` option keeps its original slug so existing shortcuts continue to work. The Linux `.rpm` and `.deb` packages and the Windows installer add both **RetakeForge** and **RetakeForge Replay** to your app menu (and on Windows, to your desktop when desktop shortcuts are enabled). On macOS, open **RetakeForge** and choose **File > Open RetakeForge Replay** in the top menu bar to launch Replay in its own window without using Terminal. With the Linux AppImage, start Replay by adding `--launcher replay` to the command.

### Where Replay keeps saved clips

Replay creates a private folder for clips when it first needs it:

| System | Saved clips | Exported copies |
|----|----|----|
| Linux | `~/.local/share/retakeforge/dvr-library` | `~/.local/share/retakeforge/exports` |
| Windows | `%LOCALAPPDATA%\retakeforge\dvr-library` | `%LOCALAPPDATA%\retakeforge\exports` |
| macOS | `~/Library/Application Support/retakeforge/dvr-library` | `~/Library/Application Support/retakeforge/exports` |

To keep clips or exported copies somewhere else, set `RETAKEFORGE_DVR_LIBRARY_DIR` or `RETAKEFORGE_DVR_EXPORT_DIR` to a full path on a permanent drive. Replay refuses temporary folders and paths that contain links, and says why on screen. On Windows and macOS, your saved clips and your export folder must be on the same drive or volume so Replay can publish exported copies without leaving temporary files in the export folder: if you move saved clips to another drive with `RETAKEFORGE_DVR_LIBRARY_DIR`, also set `RETAKEFORGE_DVR_EXPORT_DIR` to a folder on that same drive, and if you move the export folder, keep it on the same drive as your saved clips. If `XDG_DATA_HOME` is set on Linux, both default folders are inside it instead.

On Windows and macOS there are a few more rules:

- **The folder must stay on this computer.** Replay refuses the usual folders of OneDrive, iCloud, Dropbox and Google Drive, because saving a clip is not permission to upload it. On a Mac that includes Desktop and Documents, which iCloud can copy. Replay cannot recognize a sync service that uses some other folder.
- **The drive must be able to keep other accounts out.** That means NTFS or ReFS on Windows, and APFS or Mac OS Extended on a Mac. Network drives, memory sticks and exFAT drives are refused.
- **Only your account can open the clips.** Replay sets this on the folder it creates, and will not use a folder that lets other people in. Administrators can still get access.

### What "Saved clip" means after a power cut

Replay shows "Saved clip" only after the video and its records have been written and the system has been told to empty the drive's own cache. If the power fails earlier, the unfinished clip does not appear in your list, and the clips you already had are not touched.

- **macOS:** Replay asks for a full flush (`F_FULLFSYNC`), which Apple provides for this purpose.
- **Windows:** Replay flushes each file before and after it gets its final name, and then the folder. Microsoft documents what a flush writes, but makes no promise about a power cut in the middle of a rename.
- **All systems:** A drive that says it has stored data when it has not can still lose a clip. We test by ending the app at every step of a Save. We have not tested by cutting the power.

## Where to find the logs

RetakeForge writes one log file per day, named `retakeforge.log.YYYY-MM-DD`. A log helps when you [report a problem](https://github.com/cybersader/retakeforge/issues). Remove names, folder paths and stream keys before you share one.

| System | Folder |
|----|----|
| Linux | `~/.local/share/com.retakeforge.app/logs` |
| Windows | `%APPDATA%\com.retakeforge.app\logs` |
| macOS | `~/Library/Application Support/com.retakeforge.app/logs` |
| Any system, running from source | `logs/` in the source folder |

## First-Launch Warnings

RetakeForge alpha installers are **not yet code-signed for Windows or macOS**, so those systems show a warning the first time you launch the app. In-app alpha update files do carry a Minisign signature that RetakeForge checks before it offers to install them, but Windows and macOS do not use that signature for OS Gatekeeper or SmartScreen checks.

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

The AppImage includes GStreamer and a small part of FFmpeg that can only decode H.264 and AAC. For MP4 export and for a camera in Replay you still need the FFmpeg program from your distribution. To see everything it includes, with licences and links to the source code, run `./RetakeForge_*_amd64.AppImage --appimage-extract` and open `squashfs-root/usr/share/doc/retakeforge/bundled/BUNDLED_SOFTWARE.txt`.

:::note
In AppImages up to `v0.1.0-alpha.7`, video did not play on Fedora and similar systems, and MP4 export could fail there. Update to a newer version.
:::

## Updates

In-app updates are off by default. In Replay, open **Updates** from the three dots menu at the top right of the start screen. After you select **Turn on Alpha updates** (or choose **Alpha** under **Which versions do you want?**), RetakeForge looks for a new version only when you select **Check now**. If there is one, select **Download version** (on a Linux `.rpm` or `.deb` install, the button says **Download the AppImage**). RetakeForge checks the file's Minisign signature, and nothing is installed until you choose the next step:

- **Linux AppImage:** Select **Install version**, and then close and reopen RetakeForge. The previous version stays next to the new one as a backup.
- **Linux `.rpm` or `.deb`:** Download the newer package from GitHub Releases and install it with the same command as before. The in-app download is the AppImage and does not replace an installed package.
- **Windows:** Select **Show the next steps**, close RetakeForge, and run the installer it shows you.
- **macOS:** Select **Show the next steps**, close RetakeForge, unpack the file it shows you, and replace the app in your Applications folder.

:::caution
In versions up to `v0.1.0-alpha.11`, **Check now** never finishes when it asks GitHub. Download the newer version by hand once.
:::

See [Signed alpha updates](../early-access.md#signed-alpha-updates) for updates from a venue mirror or a USB drive.

## Runtime Requirements (Required for Prebuilt Installers and Source Builds)

Prebuilt installers do not bundle FFmpeg or OBS Studio. Install both before recording or exporting:

- **FFmpeg:** Required on your system `PATH` for default MP4 export, thumbnails, and a camera in Replay without OBS. A camera needs FFmpeg 5.1 or later. Ubuntu 22.04 only has version 4.4, so use OBS there or install a newer FFmpeg. If FFmpeg is missing or too old, Replay says so on the start screen (or in the **Camera** window while video arrives from OBS), and the video from OBS still works.
  - **Windows:** `winget install Gyan.FFmpeg` (then choose **Look for cameras again** in Replay, or download from [gyan.dev](https://www.gyan.dev/ffmpeg/builds/) and add it to `PATH`).
  - **macOS:** `brew install ffmpeg`
  - **Debian/Ubuntu:** `sudo apt install ffmpeg`
  - **Fedora:** `sudo dnf install ffmpeg-free`, or `ffmpeg` if you use RPM Fusion
- **OBS Studio (28+):** Download from [obsproject.com](https://obsproject.com). Required for RetakeForge Creator Mode, optional for RetakeForge Replay.

## Prerequisites (Building from Source)

Skip this section if you installed a prebuilt release above. You need these tools only to compile RetakeForge from source:

- **Rust (1.94+ stable):** Install from [rustup.rs](https://rustup.rs) and restart your terminal. On Windows, run `rustup-init.exe`. On macOS and Linux, run `curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh`.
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

- [Use RetakeForge Replay](../replay/index.mdx)
- [Configure OBS for RetakeForge](./obs-setup.md)
- [Make your first recording](./first-recording.md)
