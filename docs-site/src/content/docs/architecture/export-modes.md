---
title: Export Modes
description: How codec copy works today and how planned boundary re-encoding differs.
---

RetakeForge currently implements Codec Copy export. Experimental Boundary Re-encode is a planned design for a future release.

## Codec Copy (Default)

RetakeForge copies the encoded video directly into the output container without decoding or re-encoding it.

```text
GOPs in buffer
    -> Write FLV intermediate (raw bytes, no decode)
    -> ffmpeg -c copy output.mp4
    -> Chapter metadata via FFMETADATA
```

**Strengths:** Instant export, lossless quality, zero CPU re-encoding overhead.

**Constraint:** Cuts happen only at keyframe boundaries. Configure [OBS encoder settings](../getting-started/obs-setup.md) (`bframes=0`, `keyframe=1s`) for clean results.

## Boundary Re-encode (Planned, Not Yet Implemented)

A planned hybrid export mode would keep codec copy for most of the video while selectively re-encoding short spans around cut boundaries when B-frames are enabled.

```text
Planned pipeline (not yet built):
For each cut boundary:
    Decode boundary frames from adjacent GOPs
    Re-encode ~0.5 to 2 seconds around the cut
Concatenate: [remuxed] + [re-encoded boundary] + [remuxed] + ...
```

Codec Copy remains the only implemented mode today and will stay the default even after Boundary Re-encode is built, because boundary re-encoding adds processing time and can introduce visible seams.

## Future: Full Re-encode

A full re-encode mode (for changing codec, resolution, or bitrate) is not currently planned.
