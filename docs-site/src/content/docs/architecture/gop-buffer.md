---
title: GOP Buffer
description: How RetakeForge buffers H.264 GOPs in memory and why keyframe settings matter.
---

## What is a GOP?

A **GOP** (Group of Pictures) is a sequence of video frames that starts with a keyframe. RetakeForge stores whole GOPs in its buffer because cutting inside a GOP would require re-encoding.

```
GOP
┌──────────────────────────────────────────┐
│  I    P    P    P    P    P    P    P    │
│  ^                                       │
│  Keyframe (self-contained)               │
└──────────────────────────────────────────┘
```

## Frame Types

**I-Frame (Keyframe):** Complete image, can be decoded independently. First frame of every GOP.

**P-Frame (Predicted):** Stores differences from previous frames. Smaller than I-frames.

**B-Frame (Bidirectional):** References both past and future frames. Smallest, but causes problems at cut points.

## Why Clean Cuts Require Keyframes

- Cutting at a **P-frame**: missing reference data, decoder errors
- Cutting at a **B-frame**: missing both references, visual garbage
- Cutting at an **I-frame**: clean, self-contained starting point

This is why RetakeForge's rewind and pause always snap to the nearest keyframe boundary.

## Keyframe Interval

| OBS Setting | GOP Length | Rewind Granularity |
|-------------|-----------|-------------------|
| Default (2s) | ~2 seconds | ~2 sec precision |
| **1s (recommended)** | ~1 second | ~1 sec precision |
| 0.5s | ~0.5 seconds | Finer, but larger files |

## Why B-Frames Must Be Disabled

B-frames reference **future** frames. When RetakeForge cuts at a GOP boundary (e.g., on pause), trailing B-frames lose their forward reference and produce decode artifacts.

With `bframes=0`, all inter-frames are P-frames (backward references only), making every GOP boundary a clean cut point.

**Trade-off:** ~15-20% larger file size, slightly less compression efficiency.

## Buffer Memory

```
Buffer Size = Bitrate x Duration / 8

Example: 1080p30 at 8 Mbps, 30-second buffer
= 8,000,000 x 30 / 8 = 30 MB
```

| Resolution | Bitrate | 30 sec | 60 sec |
|------------|---------|--------|--------|
| 1080p30 | 8 Mbps | 30 MB | 60 MB |
| 1080p60 | 12 Mbps | 45 MB | 90 MB |
| 4K30 | 35 Mbps | 131 MB | 262 MB |

The buffer uses a `VecDeque<Gop>`. When the buffer reaches its duration limit, it drops the oldest GOPs first.
