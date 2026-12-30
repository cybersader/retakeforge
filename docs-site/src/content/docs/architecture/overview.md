---
title: Architecture Overview
description: How RetakeForge and RetakeForge Replay share one local engine, RetakeForge Core, for capture, buffering, saving, and export.
---

RetakeForge is an open-source DVR platform where you edit as you record and curate as you capture. It is a Tauri + Rust desktop app with two launchers. Both use the same local engine, **RetakeForge Core**, and each has its own window and purpose.

| Launcher | What it does | Main video source |
|----------|--------------|-------------------|
| **RetakeForge** | Records from OBS, lets you rewind and retake, and exports a clean file | OBS over local RTMP |
| **RetakeForge Replay** | Plays a delayed picture on a TV, with temporary Look-Back and optional local Save | A camera through Direct Capture, or OBS over local RTMP |

RetakeForge Core is not a separate program or download. It is the part of the code that both apps share: capture, the rolling buffer, the delay, saving, the clip library and export. It does not assume a particular sport or type of video. Optional Domain Packs add specialist terms and fields without changing the recorder.

## Creator Pipeline

```
OBS Studio
    |
    v  RTMP stream (localhost:1935)
RetakeForge
    |-- RTMP Server (rml_rtmp, receives H.264 + AAC)
    |-- GOP Builder (assembles frames into GOPs)
    |-- Ring Buffer (VecDeque of GOPs, ~60 MB/min)
    |-- Pause/Resume (AtomicBool, discards partial GOPs)
    |-- Markers (buffer-relative timestamps)
    |-- Stitcher (FLV intermediate -> FFmpeg CLI remux)
    v
Clean Output File (.mp4) + Chapter Metadata
```

## Key Design Choices

**RTMP for transport.** OBS streams to a local RTMP server. No plugins or custom OBS builds needed.

**Buffer encoded GOPs, not raw frames.** H.264 GOPs are stored as-is in memory. At 8 Mbps, a 30-second buffer uses ~30 MB.

**Codec copy (remux-only) export.** No re-encoding means instant, lossless output. The trade-off is GOP-level cut granularity.

**Tauri + Rust backend, SolidJS frontend.** Native performance with a reactive UI. No virtual DOM overhead.

**GOP-level granularity.** Cuts happen at keyframe boundaries only. This is an architectural constraint of codec copy. See [GOP Buffer](./gop-buffer.md) for details.

## Data Flow

### Normal Recording
1. OBS encodes frames to H.264 NAL units
2. RTMP server receives the encoded stream
3. GOP Builder groups frames into GOPs at keyframe boundaries
4. GOPs pushed to ring buffer (oldest evicted when full)

### Retry and Rewind
1. User triggers Retry (`R` or `Ctrl+Shift+T`) or Rewind (`Shift+R` or `Ctrl+Shift+R`)
2. Retry keeps the whole prior take as an Alternative. Rewind ends it at the last keyframe that lies at least the chosen seconds back, and files the GOPs after that as an `abandoned` take
3. Recording continues into a fresh take. After Rewind it begins with the next keyframe, because the GOP that was open at the press belongs to the part left out

### Export
1. Collect Good Takes from all Segments in order
2. Write GOPs to intermediate FLV file (raw byte copy)
3. Remux FLV to MP4 via FFmpeg CLI (`-c copy`)
4. Inject chapter metadata from markers

### Replay

1. Direct Capture reads a camera through V4L2 on Linux, DirectShow on Windows, or AVFoundation on macOS. It accepts 30 fps and 29.97 fps NTSC modes up to 1920x1080.
2. The encoder produces H.264 in groups of about one second. Replay tests the available hardware encoders with the camera before it chooses one.
3. Live Delay plays from the rolling buffer. Look-Back moves the playback position for a while without saving anything.
4. Save writes the chosen range to local storage. Footage that nobody saves rolls out of the buffer.
5. The Private Library opens only after Replay confirms that the display is not mirrored to a shared TV. Linux, Windows, and macOS each use their own display check, and an uncertain result keeps the Library closed.

The Windows and macOS capture, encoder, and display paths still need testing on physical hardware. Wired HDMI timing still needs to be measured on every system.

## Optional Network Features

Capture, Live Delay, and export work without internet or an account, and so do Save and Private Review. Two optional features can use a network after you turn them on:

- **Signed alpha updates:** Updates are off by default. When you check a channel, RetakeForge verifies the file against a public key built into the app before it stages the update. It refuses to stage or install an update during capture or Live Delay.
- **Remote Clip Sharing (alpha, optional):** Saving a clip keeps it local and never releases it. Sharing defaults to Local only, requires two confirmations naming specific enrolled devices, permissions, and an expiry time, and encrypts clips locally before transfer with no unencrypted fallback. Supported transports are offline local bundles, an encrypted HTTPS mailbox you control, and an opt-in direct peer transfer (`remote-share-iroh`) that standard published installers leave out. Both sending and receiving live in Desk settings, though real two-computer testing is still pending.

See [Alpha & Pilot Testing](../early-access.md) for what the current alpha includes.

## Memory Budget

| Resolution | Bitrate | 30 sec | 60 sec |
|------------|---------|--------|--------|
| 1080p30 | 8 Mbps | 30 MB | 60 MB |
| 1080p60 | 12 Mbps | 45 MB | 90 MB |
| 4K30 | 35 Mbps | 131 MB | 262 MB |

## Technology Stack

| Layer | Technology |
|-------|-----------|
| Backend | Rust, Tauri 2.x |
| RTMP | rml_rtmp |
| Async runtime | Tokio |
| Video export | FFmpeg CLI (codec copy) |
| Frontend | SolidJS, Tailwind CSS v4 |
| Logging | tracing + tracing-appender |
