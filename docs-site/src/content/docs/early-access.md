---
title: Alpha & Pilot Testing
description: Current alpha release status, what works today versus what still needs physical hardware testing, and how to test RetakeForge and RetakeForge Replay.
---

RetakeForge is open source under **AGPL-3.0-or-later** (with no contributor agreement and no commercial license offer) and is entering **public alpha**. Prebuilt alpha installers are published on [GitHub Releases](https://github.com/cybersader/retakeforge/releases) starting with `v0.1.0-alpha.6`, and you can plan a Replay rig with the interactive [Replay Setup Planner](./replay/setup.mdx).

## Important limits for v0.1.0-alpha.19

- **Unsigned installers and Apple Silicon only:** Windows and macOS installers are not code-signed yet, so SmartScreen and Gatekeeper show warnings on first launch. The macOS build is Apple Silicon (`arm64`) only.
- **Saving and exporting clips on Windows and macOS are new:** Saving clips, Private Review, and exporting copies pass automated tests on Windows and macOS, but nobody has tried them on a physical Windows PC or Mac yet. Domain Packs still work on Linux only, and Replay says so on screen.
- **The new AppImage has not run on Intel or AMD graphics yet:** It is checked on Fedora and Ubuntu with the same drivers drawing in software. Use the `.rpm` on Fedora and the `.deb` on Ubuntu or Debian where you can. See [Linux installation](./getting-started/installation.md#linux).
- **The remote is new:** RetakeForge Replay now works with only a TV remote, and Back opens a menu with **Stop Live Delay**. Nobody has tried it with a real remote and TV yet. `v0.1.0-alpha.13` and older have no Stop button while delayed video plays.
- **A TV as the only screen:** Saved clips stay closed on such a computer until you open the three dots menu on the start screen, choose **Settings**, and set **Show saved clips when a TV is the only screen** to **On, the whole room can see them**.
- **Live Delay works best with hardware graphics:** On a Linux computer without them, such as a virtual machine, Live Delay can take a few seconds longer to start, and the picture can drop out briefly when the computer is busy.
- **Discard tail while recording:** Pressing **Discard** while recording can keep up to one second of the mistake at the beginning of the next Take, up to the next keyframe.
- **No clip deletion yet:** Saved clips in the Library cannot be deleted from inside the app yet.
- **Creator Library scope:** The recording app's Library shows only the open project, and trims made there do not apply when you export the project.
- **Undo waits for the stream to stop:** In the recording app, **Undo** and **Redo** work only after streaming in OBS has stopped.
- **Older recording lengths:** Projects recorded in earlier versions still show a slightly short length in the Segment list, though playback and export use the real length.
- **Untested hardware and editors:** This version has not been tried on a physical Windows PC or Mac, with a real TV, remote, or phone, with a real camera, or in an external video editing program, and Remote Clip Sharing has not been tested between two real computers.
- **Included decoders and separate runtime tools:** Default installers include the experimental pure-Rust ArtCraft media backend, which compiles in H.264 and AAC decoders (`craft-video` and `craft-audio`). Installers do not bundle the FFmpeg program or OBS Studio; install FFmpeg on your `PATH` for default MP4 export and Replay Direct Capture, and install OBS Studio 28+ for Creator Mode.
- **No direct peer transfer in installers:** Optional direct computer-to-computer clip transfer (`remote-share-iroh`) is left out of standard published installers.

## What is ready to test today

The `0.1.0-alpha.19` release line ships two separate desktop launchers that share one local engine, RetakeForge Core:

- **RetakeForge (creator recorder with OBS):** Rewind while recording over local RTMP, keep every take without overwriting earlier attempts, and export MP4 files without re-encoding on Windows, macOS, and Linux.
- **RetakeForge Replay (delayed TV playback):** Run Live Delay, look back temporarily without saving, and save chosen clips to local storage on Linux, Windows, and macOS (untested on a physical Windows PC or Mac). Linux (`x86_64`) is the primary pilot target.

### Replay progress on each system

Replay code builds across all three desktop systems, but automated tests do not qualify a real camera, computer, and TV together. Treat Windows and macOS Replay capture as experimental until physical hardware testing is finished.

Everyone can choose a camera on the start screen of the installed app. In this version that has been tried with a virtual camera on Linux only, and a real USB camera was only tried for a few minutes on an earlier version.

| Area | Linux | Windows | macOS |
| --- | --- | --- | --- |
| Hardware H.264 encoding | NVENC, VA-API, and Quick Sync candidates | NVENC, Quick Sync, and AMF candidates (physical test pending) | VideoToolbox candidate (physical test pending) |
| Private Library display check | Implemented, physical HDMI test pending | Implemented, physical test pending | Implemented, physical test pending |
| Save clips, Private Review, and Export a copy | Supported | Supported, physical test pending | Supported, physical test pending |
| Domain Packs | Supported | Not available yet | Not available yet |
| Camera without OBS, 29.97 and 30 fps | Tried with a virtual camera in the installed app | Included, but not tried yet | Included, but not tried yet |

Replay tests each encoder candidate with your camera before using it. If Replay cannot confirm that a display is private and not mirrored, it keeps the Private Library closed.

The timing of the delay on a wired TV still needs to be measured with a witness camera filming a clock and the room TV on every system.

## Signed alpha updates

Updates are off by default, so the app never looks for a new version until you open **Updates** (in Replay, from the three dots menu on the start screen), select **Turn on Alpha updates** or choose **Stable**, **Beta**, or **Alpha**, and select **Check now**. If there is a newer version, you choose when to download it and when to install it. Updates wait while you are recording, streaming, or running Live Delay.

Every update file for Linux, Windows, and macOS carries a Minisign signature. RetakeForge checks it after the download, and a file that fails this safety check is never installed.

Updates come from GitHub Releases unless you choose another source. Under **For technicians** in the Updates window, you can enter the address of a copy kept at your venue (a mirror), or select **Choose folder** to use an update from a folder or USB drive without internet.

:::caution
In-app updates from GitHub do not work in versions up to `v0.1.0-alpha.11`: the check never finishes. Download the newer version by hand once from [GitHub Releases](https://github.com/cybersader/retakeforge/releases).
:::

These update signatures are separate from Windows Authenticode and Apple Developer ID code signing. Because alpha installers are unsigned, you will see [first-launch warnings](./getting-started/installation.md#first-launch-warnings) when installing a build.

## Remote Clip Sharing (alpha, optional)

Remote Clip Sharing is optional, and Replay works completely offline without it. Saving a clip never shares it. The default setting is **Local only**, which opens no remote sharing connections.

- **Two-step release approval:** Choose the saved clip, who agreed that you share it, enrolled devices, download permission, and expiry, then review and confirm the summary. The other person can only see the clip if they may save a copy, because this version cannot play a received clip. A link alone never grants access.
- **End-to-end encryption:** Clips are encrypted before leaving your computer so only the enrolled devices you selected can decrypt them. If encryption fails, nothing is sent.
- **Choose the delivery path:** Use an encrypted remote mailbox on a server you control, local encrypted bundles (offline), or direct peer transfer when compiled with the opt-in `remote-share-iroh` feature (not included in standard published installers).
- **Revocation:** You can revoke access for future pulls and stop in-flight mailbox uploads, though revocation cannot recall files already downloaded.

Real two-machine field qualification of Remote Clip Sharing across venue networks has not been completed yet.

## Sharing feedback or hardware notes

1. **For a pool, gym, or studio Replay rig:** Walk through the [Replay Setup Planner](./replay/setup.mdx) and copy your Shareable Link or Checklist. Shared links contain only equipment choices (no personal data or footage).
2. **Report bugs, hardware notes, or docs corrections:** Open an issue on [GitHub Issues](https://github.com/cybersader/retakeforge/issues) with your OS, app version, and setup notes.
