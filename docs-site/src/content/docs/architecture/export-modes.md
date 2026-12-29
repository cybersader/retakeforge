---
title: Export Modes
description: How codec copy export works today and how planned boundary re-encoding differs.
---

RetakeForge currently implements **Codec Copy** export. Experimental **Boundary Re-encode** is a planned design for a future release. For user-facing export steps and safety checks, see [Export Workflow](../guides/export-workflow.md).

## Codec Copy (Default)

RetakeForge reads one group of pictures (GOP) at a time from the in-memory ring buffer or disk spool and writes the encoded H.264 and AAC packets directly into the output container without decoding or re-encoding them.

```text
GOPs (memory ring buffer or disk spool, streamed one GOP at a time)
    -> Write temporary FLV + FFMETADATA chapters beside your recordings
    -> Remux via selected media backend (FFmpeg program or ArtCraft)
    -> Write temporary output beside destination, then atomically replace target MP4
```

Putting the temporary working folder (`retakeforge-export-*`) beside your recordings avoids filling memory-backed `/tmp` directories on Linux systems during multi-hour exports. Streaming one GOP at a time keeps memory usage low and avoids stalling an active recording.

**Characteristics:**

- Keeps the original encoded video quality without re-encoding CPU overhead.
- Cuts happen only at keyframe boundaries, so configure [OBS encoder settings](../getting-started/obs-setup.md) with a 1-second keyframe interval and `bframes=0`.
- At a cut between non-contiguous groups, the last frame before the cut may extend slightly (up to about 25 ms) so audio does not overlap across the join, keeping audio and video synchronized.
- If a project mixes Takes recorded with different OBS codec settings, the first exported group with known headers sets the container header and RetakeForge warns you to verify playback before sharing.

## Boundary Re-encode (Planned, Not Yet Implemented)

A planned hybrid export mode would keep codec copy for most of the video while selectively re-encoding short spans around cut boundaries when B-frames are enabled.

```text
Planned pipeline (not yet built):
For each cut boundary:
    Decode boundary frames from adjacent GOPs
    Re-encode ~0.5 to 2 seconds around the cut
Concatenate: [remuxed] + [re-encoded boundary] + [remuxed] + ...
```

Codec Copy remains the only implemented mode today and will remain the default after Boundary Re-encode is built, because boundary re-encoding adds processing time and can introduce visible seams.

## Future: Full Re-encode

A full re-encode mode for changing codec, resolution, or bitrate is not currently planned.
