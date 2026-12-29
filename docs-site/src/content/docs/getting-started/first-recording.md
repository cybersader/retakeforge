---
title: First Recording
description: A quick walkthrough of your first recording session with RetakeForge.
---

This tutorial walks through a complete Creator Mode recording session in under two minutes. Make sure FFmpeg is on your `PATH` and OBS Studio is configured per [OBS Setup](./obs-setup.md).

## 1. Start RetakeForge

Open **RetakeForge**. In the welcome window, choose **Create my first project**. If you see **Choose a project** instead, select **New project**.

## 2. Start Streaming from OBS

In OBS, click **Start Streaming**. Switch back to RetakeForge and wait for **Start Recording** to appear. If it doesn't appear, check your [OBS stream target](./obs-setup.md).

## 3. Record Some Content

Click **Start Recording** in RetakeForge. Streaming alone sends video to the app without saving a Take. Wait for the red **REC** timer to start, then talk for about 30 seconds.

## 4. Retry or Rewind a Bad Take

Press **R** (or global **Ctrl+Shift+T**) to retry the current take, or **Shift+R** (global **Ctrl+Shift+R**) to scrap the active recording take at the nearest keyframe boundary without overwriting earlier takes.

After pressing **R**, record the replacement for about 10 seconds. The first Take stays in the project as an Alternative.

## 5. Start a second chapter

Press **N** to start a new Segment while recording. Each Segment with a Good Take becomes a chapter. Keep talking for another five seconds. In OBS, click **Stop Streaming**, then return to RetakeForge.

## 6. Export to MP4

Open the **Export** tab (Ctrl+4 on Windows or Linux, Command+4 on Mac). Choose **Export MP4** or press **E**. Choose a folder and file name, then click **Save**.

Open the MP4 in a video player. You should hear your replacement and the second Segment, without the first attempt. RetakeForge copies every Good Take in order without re-encoding the video.

## What Just Happened

1. OBS streamed H.264 and AAC over local RTMP to `127.0.0.1:1935`.
2. RetakeForge buffered the encoded GOPs in memory (about 1 MB/sec at 8 Mbps).
3. Retry or Rewind started a clean take at the nearest keyframe boundary without deleting earlier attempts.
4. Export remuxed every Good Take into a single MP4 with chapter metadata.

## Next Steps

- Learn how [Segments and Takes](../guides/segments-and-takes.md) organize your recording.
- Explore [Keyboard Shortcuts](../guides/keyboard-shortcuts.md) for faster workflows.
- Understand [The Forge Layout](../guides/the-forge-layout.md) to navigate the workspace.
