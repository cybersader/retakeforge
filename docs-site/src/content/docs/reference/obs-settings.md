---
title: OBS Settings Reference
description: Recommended OBS encoder settings for RetakeForge, by encoder type.
---

## Recommended Settings

| Setting | Value | Effect |
|---------|-------|--------|
| Keyframe Interval | **1 second** | ~1s rewind/pause granularity |
| B-Frames | **0** | Clean cuts at all GOP boundaries |
| Output Mode | **Advanced** | Required to access encoder settings |

## By Encoder

### NVENC (NVIDIA)

| Setting | Value |
|---------|-------|
| Keyframe Interval | 1 |
| B-Frames | 0 |
| Look-ahead | Unchecked |

### x264 (CPU)

| Setting | Value |
|---------|-------|
| Keyframe Interval | 1 |
| x264 Options | `bframes=0` |

Alternative: set **Tune** to `zerolatency` (disables B-frames and adds other low-latency optimizations).

### AMD AMF

| Setting | Value |
|---------|-------|
| Keyframe Interval | 1 |
| B-Frames | 0 (if available in your driver version) |

## What Happens Without These Settings

### Default keyframe interval (2s)

Rewind and pause granularity drops to ~2 seconds. You lose up to 2 seconds of footage on each pause instead of ~1 second, and after Rewind the new part can begin up to 2 seconds after the press.

### B-frames enabled (default)

B-frames reference future frames. When RetakeForge cuts at a GOP boundary, trailing B-frames lose their forward reference and produce **visual glitches** (green frames, blocky artifacts) at edit points in the exported file.

### No settings configured

The app still works, but:
- Pause loses more footage than expected
- Export may have visual artifacts at cut points
- Frame-accurate boundary re-encode is planned for a future release, so today codec copy requires these OBS settings for clean cuts.

:::tip
RetakeForge checks incoming GOP intervals automatically while OBS is streaming and displays a banner if your keyframe interval is longer than recommended. You can also inspect OBS connection details in **Settings > OBS** inside the app.
:::

## Stream Target

| Field | Value |
|-------|-------|
| Service | Custom... |
| Server | `rtmp://localhost:1935/live` |
| Stream Key | Any value (e.g., `retake`) |
