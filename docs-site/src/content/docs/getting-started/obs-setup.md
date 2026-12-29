---
title: OBS Setup
description: Configure OBS Studio to stream to RetakeForge with optimal encoder settings.
---

RetakeForge receives video from OBS via a local RTMP stream. This page covers the required streaming target and recommended encoder settings.

## Stream Target

1. Open OBS Studio
2. Go to **Settings > Stream**
3. Set Service to **Custom...**
4. Set Server to `rtmp://localhost:1935/live`
5. Set Stream Key to anything (e.g., `retake`)
6. Click OK

In OBS, **Start Streaming** sends video to RetakeForge. To save a Take, click **Start Recording** in RetakeForge too. See [First Recording](./first-recording.md).

## Encoder Settings

Go to **Settings > Output**, set Output Mode to **Advanced**, then open the **Streaming** tab.

:::caution
These settings are important. Without them, pause may lose extra footage and exports may have visual glitches at edit boundaries.
:::

### NVENC (NVIDIA GPU)

| Setting | Value | Why |
|---------|-------|-----|
| Keyframe Interval | **1** second | Controls rewind/pause precision |
| B-Frames | **0** | Prevents artifacts at edit points |
| Look-ahead | **Unchecked** | Less useful without B-frames |

### x264 (CPU)

| Setting | Value | Why |
|---------|-------|-----|
| Keyframe Interval | **1** second | Controls rewind/pause precision |
| x264 Options | `bframes=0` | Disables B-frames |

Alternatively, set **Tune** to `zerolatency` (also disables B-frames).

### Why These Settings Matter

RetakeForge uses **codec copy** (no re-encoding) for instant, lossless exports. Cuts can only happen at keyframe boundaries. B-frames reference future frames that may not exist after a cut, causing visual glitches.

- **Keyframe = 1s** gives ~1 second rewind/pause granularity
- **B-frames = 0** ensures clean cuts at any GOP boundary

See [GOP Buffer](../architecture/gop-buffer.md) for the full technical explanation.

## Replay Live Delay

RetakeForge Replay plays the OBS stream as it arrives, without re-encoding it. Live Delay therefore accepts only these settings:

| Setting | Required | Refused |
|---------|----------|---------|
| Frame rate (**Settings > Video**) | **30** or **29.97** fps | 60 fps |
| Keyframe interval | **1** second | 2 seconds |
| B-frames | **0** | Any |
| Sample rate (**Settings > Audio**) | **48 kHz** | 44.1 kHz |
| Channels (**Settings > Audio**) | **Stereo** | Mono |

If Replay shows "Live Delay cannot use this video format", stop the stream, correct these settings, and start the stream again. If Replay asks for a restart, restart it too.

## WebSocket (Optional)

You can record without a WebSocket password. These steps let you control OBS from RetakeForge:

1. In OBS, open **Tools > WebSocket Server Settings**. Enable the server and leave authentication on. The default port is `4455`.
2. Choose **Show Connect Info** and copy the server password. Close the connection info window and click **OK** in **WebSocket Server Settings** to apply the change.
3. In a RetakeForge project, click the **OBS** button that says **password needed** at the top right. Expand the **OBS** row with the same **password needed** message and enter the **WebSocket password**. Wait for **OBS connected**.
