<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
  <img src="docs/assets/logo-light.svg" alt="RetakeForge logo" width="112" height="112">
</picture>

# RetakeForge

### Less post, more publish.

RetakeForge lets you redo a passage while you are still recording, so you finish with one clean video and very little left to edit. It works with OBS Studio, and everything stays on your own computer.

[![Latest release](https://img.shields.io/github/v/release/cybersader/retakeforge?include_prereleases&label=release&color=f97316)](https://github.com/cybersader/retakeforge/releases)
[![App tests](https://img.shields.io/github/actions/workflow/status/cybersader/retakeforge/sim-test.yml?branch=main&label=app%20tests)](https://github.com/cybersader/retakeforge/actions/workflows/sim-test.yml)
[![Rust tests](https://img.shields.io/github/actions/workflow/status/cybersader/retakeforge/rust-check.yml?branch=main&label=rust%20tests)](https://github.com/cybersader/retakeforge/actions/workflows/rust-check.yml)
[![Licence: AGPL-3.0-or-later](https://img.shields.io/badge/licence-AGPL--3.0--or--later-blue.svg)](LICENSE)
![Platforms: Linux, Windows and macOS](https://img.shields.io/badge/platforms-Linux%20%7C%20Windows%20%7C%20macOS-555.svg)

[Download](#download) | [What works today](#what-works-today) | [Set up OBS](#set-up-obs) | [Documentation](#documentation) | [Report a problem](https://github.com/cybersader/retakeforge/issues/new/choose)

</div>

![The RetakeForge recording screen. A list of named segments shows which takes are good and which are backups, next to the live picture from OBS.](docs/assets/retakeforge-recording.png)

One download gives you two apps. **RetakeForge** is for recording videos, and **RetakeForge Replay** is for watching yourself practise.

> [!NOTE]
> RetakeForge is a public alpha. It is ready to try, but keep a second recording of anything you cannot afford to lose.

## RetakeForge: redo it while you record

You are recording with OBS and you stumble over a sentence. Press **R** and say it again. RetakeForge keeps the first attempt as a backup and carries on with the new one.

![Animation: a take is being recorded, Retry is pressed, the first take becomes a backup, and a new take starts recording below it.](docs/assets/retry-a-take.webp)

- **Your video is organised as you go.** Each part of the video is a Segment, and each attempt at it is a Take.
- **Nothing is overwritten.** You can go back to an earlier Take and choose it instead.
- **Export is quick.** Your good Takes are joined into one MP4 with chapters. The video is copied without re-encoding, so it keeps its original quality.

## RetakeForge Replay: watch yourself a few seconds later

Point a camera at the practice area and connect a TV. The TV shows everything a few seconds late, so you can finish a dive, a lift or a dance step and then turn around and watch it.

![RetakeForge Replay looking back ten seconds at a springboard dive, with a small live picture in the corner and buttons for slow motion and Save.](docs/assets/replay-look-back.jpg)

- **It runs by itself.** Set the delay once and keep practising.
- **You can look again.** Go back ten seconds, pause, or play in slow motion. The TV then returns to the delayed picture.
- **You decide what is kept.** Watching never saves anything. A clip is kept only when you press Save, which works on Linux only for now.

Replay suits any sport or activity. [Diving Forge](docs-site/src/content/docs/replay/index.mdx) is an optional add-on with dive codes and notes.

<sub>The pictures show the real app screens with a sample project and drawn sample video.</sub>

## Download

Get the newest version from the **[Releases page](https://github.com/cybersader/retakeforge/releases)** and pick the file for your computer:

| Your computer | File to download |
| --- | --- |
| Windows (64-bit) | the file ending in `x64-setup.exe` |
| Mac with Apple Silicon (M1 or newer) | the file ending in `aarch64.dmg` |
| Fedora | the file ending in `x86_64.rpm` |
| Ubuntu or Debian | the file ending in `amd64.deb` |
| Other Linux | the file ending in `amd64.AppImage` |

You also need two free programs that are installed separately:

- **[FFmpeg](https://ffmpeg.org/download.html)** creates the exported video and reads cameras in Replay.
- **[OBS Studio](https://obsproject.com/)** 28 or newer records for RetakeForge. Replay can use a camera directly, so OBS is optional there.

Windows and macOS will show a warning the first time, because the installers are not signed by Microsoft or Apple yet. The [installation guide](docs-site/src/content/docs/getting-started/installation.md) explains how to open the app, how to install FFmpeg on each system, and how to start Replay if you see only one app icon.

## What works today

| | Linux | Windows | Mac (Apple Silicon) |
| --- | --- | --- | --- |
| Record from OBS, retake and export | Yes | Yes, but not yet tried on a physical PC | Yes, but not yet tried on a physical Mac |
| Watch with a delay and look back | Yes | Experimental | Experimental |
| Save and review clips in Replay | Yes | Not yet | Not yet |

Please also know these limits:

- **Live Delay can lose the picture on a busy Linux computer.** It usually returns within a second, but sometimes it does not come back. A fix is in progress. It also needs working hardware graphics, so it can stop in a virtual machine.
- **Cuts land on keyframes**, which are about one second apart with the settings below. You cannot cut on an exact frame.
- **The delay over a wired HDMI TV has not been measured yet.**
- **Sharing clips between two real computers has not been tested yet.** Sharing is optional and turned off by default. Sending a clip directly from one computer to another is not included in the installers.
- **Cameras connected directly to Replay record without sound** for now.

The [alpha status page](docs-site/src/content/docs/early-access.md) has the full list, and the [roadmap](ROADMAP.md) shows what comes next.

## Set up OBS

In OBS, open **Settings > Stream**, choose **Custom**, and enter the server `rtmp://localhost:1935/live`. Any stream key works, for example `retake`. Then use these settings:

| OBS setting | Value | Needed for |
| --- | --- | --- |
| Keyframe interval | 1 second | Clean cuts, and required by Live Delay |
| B-frames | 0 | Clean cuts, and required by Live Delay |
| Frame rate | 30 or 29.97 fps | Required by Live Delay |
| Audio | 48 kHz, stereo | Required by Live Delay |

Live Delay refuses other formats, such as 60 fps, and tells you on screen what to change. The [OBS setup guide](docs-site/src/content/docs/getting-started/obs-setup.md) shows where to find each setting.

## Build from source

You need Rust 1.82 or newer, Bun, Node.js 22 or newer, FFmpeg, and the [build libraries for your system](docs-site/src/content/docs/getting-started/installation.md#prerequisites-building-from-source).

```bash
git clone https://github.com/cybersader/retakeforge.git
cd retakeforge
bun install
bun start
```

The first start takes a few minutes while Rust compiles. Changes to the interface then appear immediately through frontend HMR. After changing Rust code or Tauri settings, stop the app and manually restart `bun start`. [CONTRIBUTING.md](CONTRIBUTING.md) covers tests, project structure and pull requests.

## Documentation

- **Start here:** [Installation](docs-site/src/content/docs/getting-started/installation.md), [your first recording](docs-site/src/content/docs/getting-started/first-recording.md), [keyboard shortcuts](docs-site/src/content/docs/guides/keyboard-shortcuts.md)
- **Replay:** [Overview](docs-site/src/content/docs/replay/index.mdx), [cameras, computers and TVs](docs-site/src/content/docs/replay/hardware.mdx), [remote controls](docs-site/src/content/docs/replay/remotes.mdx)
- **Reference:** [Export and media backends](docs-site/src/content/docs/guides/export-workflow.md), [where clips are kept](docs-site/src/content/docs/getting-started/installation.md#where-replay-keeps-saved-clips), [logs](docs-site/src/content/docs/getting-started/installation.md#where-to-find-the-logs), [how it is built](docs-site/src/content/docs/architecture/overview.md)
- **Project:** [Changelog](CHANGELOG.md), [roadmap](ROADMAP.md), [contributing](CONTRIBUTING.md), [reporting a security issue](SECURITY.md)

## Licence

RetakeForge is free software under the [GNU Affero General Public License, version 3 or later](LICENSE) (`AGPL-3.0-or-later`). You may use, change and share it. If you share a changed version, or let other people use one over a network, you must also offer them its source code under the same licence. Notices for the software it includes are in [THIRD_PARTY_NOTICES.txt](THIRD_PARTY_NOTICES.txt).

RetakeForge is an independent project. It is not affiliated with, endorsed by or sponsored by OBS Studio, Streamlabs or any other streaming software vendor. OBS Studio is a trademark of the OBS Project.
