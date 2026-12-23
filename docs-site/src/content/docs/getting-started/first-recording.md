---
title: First Recording
description: A quick walkthrough of your first recording session with RetakeForge.
---

This tutorial walks through a complete Creator Mode recording session in under two minutes. Make sure FFmpeg is on your `PATH` and OBS Studio is configured per [OBS Setup](./obs-setup.md).

## 1. Start RetakeForge

Launch the installed **RetakeForge** app (or run `bun start` if you built from source), then create or open a project from the Workspace Picker.

Wait until RetakeForge shows the local RTMP server is listening on `127.0.0.1:1935`.

## 2. Start Streaming from OBS

In OBS, click **Start Streaming**. RetakeForge's status indicator turns green as incoming video arrives.

:::tip
If the status stays red, double-check your [OBS stream target](./obs-setup.md).
:::

## 3. Record Some Content

Talk for about 30 seconds. RetakeForge buffers the incoming stream as GOPs (groups of pictures) in memory.

## 4. Retry or Rewind a Bad Take

Press **R** (or global **Ctrl+Shift+T**) to retry the current take, or **Shift+R** (global **Ctrl+Shift+R**) to scrap the active recording take at the nearest keyframe boundary without overwriting earlier takes.

## 5. Add a Marker or Chapter

Press **M** (or global **Ctrl+Shift+M**) to drop a marker, or press **C** to drop a chapter marker directly. You can also promote any marker to a chapter in **Export-Prep** before exporting.

## 6. Export to MP4

Open **Export-Prep** (or click Quick Export in Capture-Edit) and click **Export MP4**. RetakeForge copies the kept GOPs into an MP4 without re-encoding them.

## What Just Happened

1. OBS streamed H.264 and AAC over local RTMP to `127.0.0.1:1935`.
2. RetakeForge buffered the encoded GOPs in memory (about 1 MB/sec at 8 Mbps).
3. Retry or Rewind started a clean take at the nearest keyframe boundary without deleting earlier attempts.
4. Export remuxed every Good Take into a single MP4 with chapter metadata.

## Next Steps

- Learn how [Segments and Takes](../guides/segments-and-takes.md) organize your recording.
- Explore [Keyboard Shortcuts](../guides/keyboard-shortcuts.md) for faster workflows.
- Understand [The Forge Layout](../guides/the-forge-layout.md) to navigate the workspace.
