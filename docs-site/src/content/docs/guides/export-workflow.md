---
title: Export Workflow
description: Export your recording as an MP4 with chapter metadata using codec copy.
---

RetakeForge combines your Good Takes into one MP4 file. It copies the encoded video without re-encoding it.

## Quick Export

Quick Export copies all Good Takes into one MP4 in a single step.

- Fastest option (sub-second for most recordings)
- The encoded video stays unchanged, so the export preserves the original quality.
- Cuts are GOP-aligned (keyframe boundaries)

## Export with Chapters

RetakeForge adds chapter metadata to the exported MP4 automatically:

- Each Segment with at least one Good Take becomes a chapter marker.
- Markers promoted to chapters in Export-Prep also appear in the chapter list.
- Chapter names can be edited in Export-Prep before export.
- Chapter metadata works in DaVinci Resolve, YouTube, and standard media players, and you can copy the chapter list from Export-Prep.

## Export Mode

RetakeForge currently exports only with **Codec Copy** (remux without re-encoding). Cuts happen on keyframe boundaries, so configure [OBS Studio](../getting-started/obs-setup.md) with a 1-second keyframe interval and zero B-frames for clean joins.

## Media Backend

Open **Settings > Media backend** in the desktop app to choose what creates MP4 exports and keyframe thumbnails:

- **FFmpeg program (default):** Uses the `ffmpeg` program on your `PATH`.
- **ArtCraft (Experimental):** A pure-Rust backend that is included in the default builds, with the `craft-media` MP4 writer and the `craft-video` H.264 and `craft-audio` AAC decoders. RetakeForge checks its result and falls back to FFmpeg if a check fails.
- **FFmpeg built in (`media-libav`):** Only for local development on Linux, started with `bun run tauri:dev:libav`. Release builds reject it.

## Planned Export Features

The following export options are planned for future releases and are not implemented yet:

- **Editor interchange files:** Exporting project timelines as FCPXML, EDL, AAF, or Premiere XML.
- **Experimental Boundary Re-encode:** Re-encoding only the frames near each cut boundary for frame-accurate joins when B-frames are enabled.

See [Export Modes architecture](../architecture/export-modes.md) for the technical design.
