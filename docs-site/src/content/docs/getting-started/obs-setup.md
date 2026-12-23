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

Now "Start Streaming" in OBS sends video to RetakeForge.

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

## WebSocket (Optional)

For OBS control features (start/stop streaming from RetakeForge):

1. Go to **Tools > WebSocket Server Settings**
2. Enable the WebSocket server
3. Note the port (default: 4455)
