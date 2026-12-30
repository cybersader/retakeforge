<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/logo-dark.svg">
  <img src="docs/assets/logo-light.svg" alt="RetakeForge logo" width="112" height="112">
</picture>

# RetakeForge

**RetakeForge is an open-source DVR platform where you edit as you record and curate as you capture.**

It keeps live video in a rolling buffer on your own computer. You can redo a part, watch it with a delay, look back or save a clip while the camera keeps running.

[![Latest release](https://img.shields.io/github/v/release/cybersader/retakeforge?include_prereleases&label=release&color=f97316)](https://github.com/cybersader/retakeforge/releases)
[![App tests](https://img.shields.io/github/actions/workflow/status/cybersader/retakeforge/sim-test.yml?branch=main&label=app%20tests)](https://github.com/cybersader/retakeforge/actions/workflows/sim-test.yml)
[![Rust tests](https://img.shields.io/github/actions/workflow/status/cybersader/retakeforge/rust-check.yml?branch=main&label=rust%20tests)](https://github.com/cybersader/retakeforge/actions/workflows/rust-check.yml)
[![Licence: AGPL-3.0-or-later](https://img.shields.io/badge/licence-AGPL--3.0--or--later-blue.svg)](LICENSE)
![Platforms: Linux, Windows and macOS](https://img.shields.io/badge/platforms-Linux%20%7C%20Windows%20%7C%20macOS-555.svg)

[Download](#download) | [What works today](#what-works-today) | [Set up OBS](#set-up-obs) | [Documentation](#documentation) | [Report a problem](https://github.com/cybersader/retakeforge/issues/new/choose)

</div>

![The RetakeForge recording screen. A list of named segments shows which takes are good and which are backups, next to the live picture from OBS.](docs/assets/retakeforge-recording.png)

Two apps run on the same engine, **RetakeForge Core**, and the installer includes both. Core does the buffering, the delay, the saving and the clip library.

| | What it is | Who it is for |
| --- | --- | --- |
| **RetakeForge** | A recorder that organizes your recording into Segments and Takes while OBS streams, so you can retry stumbles and export a chaptered MP4 right away. | People who make tutorials, courses, demos and videos |
| **RetakeForge Replay** | A modular DVR for whatever your camera is pointed at. It turns a computer, a camera and a TV into an instant replay system. | Coaches, athletes, dancers, teachers and anyone who practises |

> [!NOTE]
> RetakeForge is a public alpha and still has bugs. Record in OBS at the same time if you cannot afford to lose the footage.

## RetakeForge: retake mistakes while you record

Recording software usually hands you one long file, mistakes included, and the real work starts afterwards in an editor. RetakeForge moves that work into the recording itself. When you stumble, press **R** and say it again. The new attempt becomes part of the video, and the old one stays as an Alternative backup. You can also press **X** to discard the running Take and continue recording in a new Take.

![Animation: a take is being recorded, Retry is pressed, the first take becomes a backup, and a new take starts recording below it.](docs/assets/retry-a-take.webp)

- **Every attempt is kept and organised.** The parts of your video are Segments, and each attempt at a part is a Take. You can switch to an earlier Take, and add marks, chapters and notes to any Take.
- **The original quality is kept.** Export joins the Takes marked as Good into one MP4 file with chapters, and copies the recorded video without re-encoding it.
- **OBS stays in charge of the picture.** Your scenes, cameras and overlays work as they do now. RetakeForge needs no OBS plugin.

## RetakeForge Replay: a modular DVR for practice

Replay is an instant replay system you build from your own camera, computer and TV. The TV runs between 4 and 45 seconds behind real life, so an athlete can finish an attempt, walk over and watch it, with nobody at the controls. From the same buffer you can rewind, play in slow motion and keep the clips worth having.

![RetakeForge Replay in Look-Back. A diver is in the air ten seconds back. The bar below shows the last 45 seconds, the part that Save will keep, the buttons for 10 seconds back, pause, slow motion and Live, and an orange button Save 7s.](docs/assets/replay-look-back.jpg)

It is made of parts you choose, so the same system can fit a pool deck, a gym or a dance studio:

| Part | Your choices |
| --- | --- |
| **Video source** | A camera connected to the computer, or anything you can show in OBS |
| **Screen** | Any TV or display connected to the computer |
| **Controls** | A keyboard, a clicker or remote, or a phone on the same Wi-Fi |
| **Sport or subject** | None by default. Add-ons called Domain Packs bring in special terms and fields. The first is [Diving Forge](docs-site/src/content/docs/replay/index.mdx), with dive codes and notes. |
| **Clips** | Nothing is kept until you press **Save**, which works on Linux, Windows and macOS. Automated tests cover all three, but nobody has tried it on a physical Windows PC or Mac yet. Clips stay on your computer unless you turn on sharing. |

Replay needs no internet connection, account or subscription. The code is open, so you can change any part of it. A local control API, so other software can work with Replay too, is on the [roadmap](ROADMAP.md).

<sub>The pictures show the real app screens with a sample project and drawn sample video.</sub>

## Download

Download the file for your computer from the [Releases page](https://github.com/cybersader/retakeforge/releases):

| Your computer | File to download |
| --- | --- |
| Windows (64-bit) | the file ending in `x64-setup.exe` |
| Mac with Apple Silicon (M1 or newer) | the file ending in `aarch64.dmg` |
| Fedora | the file ending in `x86_64.rpm` |
| Ubuntu or Debian | the file ending in `amd64.deb` |
| Other Linux | the file ending in `amd64.AppImage` |

The installers do not include these two free programs:

- [FFmpeg](https://ffmpeg.org/download.html) is needed to export video, and to use a camera in Replay without OBS. A camera needs version 5.1 or later.
- [OBS Studio](https://obsproject.com/) 28 or newer is needed to record with RetakeForge. It is optional for Replay.

Windows and macOS will show a warning the first time, because the installers are not signed by Microsoft or Apple yet. The [installation guide](docs-site/src/content/docs/getting-started/installation.md) explains how to open the app, how to install FFmpeg on each system, and how to start Replay if you see only one app icon.

## What works today

| | Linux | Windows | Mac (Apple Silicon) |
| --- | --- | --- | --- |
| Record from OBS, retake and export | Yes | Yes, but not yet tried on a physical PC | Yes, but not yet tried on a physical Mac |
| Watch with a delay and look back | Yes | Experimental | Experimental |
| Save and review clips in Replay | Yes | Yes, but not yet tried on a physical PC | Yes, but not yet tried on a physical Mac |

Known problems and limits:

- Pressing **Discard** while recording can keep up to one second of the mistake at the beginning of the next Take.
- Saved clips in the Library cannot be deleted from inside the app yet.
- The recording app's Library shows only the open project, and trims made there do not count when you export the project.
- In the recording app, **Undo** and **Redo** work only after streaming in OBS has stopped.
- Projects recorded in earlier versions still show a slightly short length in the Segment list, though playback and export use the real length.
- This version has not been tried on a physical Windows PC or Mac, with a real TV, remote, or phone, with a real camera, or in an external video editing program.
- On a busy Linux computer, the delayed picture in Replay can still go blank for a moment, and Live Delay works best with hardware graphics rather than a virtual machine.
- Cuts are made at keyframes, which are about one second apart with the OBS settings below, and the live preview in Capture runs about two to three seconds behind OBS with 1-second keyframes.
- Clip sharing has only been tested on a single computer so far, is turned off by default, and the installers do not include direct computer-to-computer transfer.
- When Replay uses a camera without OBS, the recording has no sound.

The [alpha status page](docs-site/src/content/docs/early-access.md) has the full list, and the [roadmap](ROADMAP.md) shows what comes next.

## Set up OBS

In OBS, open **Settings > Stream**, choose **Custom**, and enter the server `rtmp://localhost:1935/live`. Any stream key works, for example `retake`. After clicking **Start Streaming** in OBS, click **Start Recording** in RetakeForge to begin saving Takes. Then use these encoder settings:

| OBS setting | Value | Needed for |
| --- | --- | --- |
| Keyframe interval | 1 second | Clean cuts, closer live preview, and required by Live Delay |
| B-frames | 0 | Clean cuts, and required by Live Delay |
| Frame rate | 30 or 29.97 fps | Required by Live Delay |
| Audio | 48 kHz, stereo | Required by Live Delay |

Live Delay refuses other formats, such as 60 fps, and tells you on screen what to change. The [OBS setup guide](docs-site/src/content/docs/getting-started/obs-setup.md) shows where to find each setting.

## Build from source

You need Rust 1.94 or newer, Bun, Node.js 22 or newer, FFmpeg, and the [build libraries for your system](docs-site/src/content/docs/getting-started/installation.md#prerequisites-building-from-source).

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
