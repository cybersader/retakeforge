---
title: Video Rendering
description: How RetakeForge displays live video in the Viewport using MediaSource Extensions.
---

The Viewport module uses **MediaSource Extensions (MSE)** to play live video from OBS. MSE lets RetakeForge feed encoded video to the browser as it arrives.

## Architecture

```
OBS → RTMP (H.264 AVC packets)
  → Rust RTMP Server
  → Ring Buffer (stores RTMP-wrapped frames as GOPs)
  → fMP4 Muxer (converts to fragmented MP4 on demand)
  → Tauri IPC (binary segments to frontend)
  → MSE SourceBuffer (browser's hardware decoder)
  → <video> element (renders in Viewport)
```

## Why MSE?

OBS **encodes** video to H.264 before sending it via RTMP. RetakeForge receives this encoded stream and needs to **decode** it to display a preview. Three approaches were considered:

| Approach | Pros | Cons |
|----------|------|------|
| **MSE (chosen)** | Hardware accelerated, zero CPU decode, native browser API | Requires fMP4 muxing |
| FFmpeg decode → Canvas | Works everywhere | High CPU, ~30% overhead |
| OBS Plugin (pre-encode capture) | Zero latency, raw frames | Requires C++ plugin maintenance |

MSE wins because the browser already has a hardware-accelerated H.264 decoder built in. We just need to package our data in the right format (fragmented MP4).

## The fMP4 Muxer

The Rust module `src-tauri/src/stitcher/fmp4.rs` converts RTMP-wrapped video data into MSE-compatible segments:

1. The muxer builds one **init segment** per stream from the AVC sequence header (SPS/PPS). This gives the browser the parameters it needs to initialize the decoder.

2. Each **media segment** contains the video frames for one GOP. The player fetches these segments as new GOPs arrive.

### Data format conversion

```
RTMP packet (5-byte header + AVCC NAL units)
  → Strip RTMP header
  → Wrap in MP4 moof/mdat boxes
  → Feed to MSE SourceBuffer
```

The NAL units keep their AVCC length prefixes, so the muxer can skip conversion to Annex B.

## Frontend: VideoPlayer Component

`src/components/modules/Viewport/VideoPlayer.tsx` manages the MSE lifecycle:

1. Creates a `MediaSource` and attaches it to a `<video>` element
2. On `sourceopen`, fetches the init segment via Tauri IPC
3. Watches for new GOPs (via `gopCount` prop changes)
4. Fetches and queues media segments
5. Appends segments to the `SourceBuffer` (handles busy state via queue)

:::tip
When hardware acceleration is available, the browser can offload H.264 decoding to reduce CPU usage.
:::

## Future: OBS Plugin (Ideas Pool)

An alternative approach for the future: write a C/C++ OBS plugin that intercepts raw frames *before* encoding, sharing them with RetakeForge via shared memory. This would eliminate the encode→decode round-trip entirely. Currently in the ideas pool, not on the roadmap.
