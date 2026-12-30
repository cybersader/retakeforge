---
title: First Recording
description: Walk through setting up a project, recording three parts, repeating a stumble, choosing Takes, and exporting a chaptered MP4.
---

This walkthrough covers a complete Creator recording session from opening RetakeForge to exporting an MP4 with chapters. Make sure FFmpeg is installed on your `PATH` (see [Installation](./installation.md)) and OBS Studio is configured per [OBS Setup](./obs-setup.md).

## 1. Open RetakeForge and Create a Project

Open **RetakeForge**. In the **Welcome to RetakeForge** window, **Create my first project** starts focused, so you can press **Enter** or click it. If you see **Choose a project** instead, click **New project**.

## 2. Start Streaming from OBS

In OBS Studio, click **Start Streaming**. Switch back to RetakeForge and wait for the live picture and the **Start Recording** button to appear below the preview.

The live preview plays completed groups of pictures and runs about two to three seconds behind OBS with the recommended 1-second keyframe interval. If **Start Recording** does not appear, check your [OBS stream target](./obs-setup.md). If port `1935` was busy, a warning banner at the top shows the fallback port (from `1936` through `1940`) to enter in OBS.

## 3. Start Recording Part 1

Click **Start Recording** in RetakeForge. Streaming alone sends video to RetakeForge without saving a Take. Wait for the red **REC** indicator and timer to start, then record your first part (for example, an introduction) for about 10 to 20 seconds.

You can rename **Segment 1** at any time by clicking its name or focusing the rename pencil button next to it.

## 4. Retry or Rewind a Bad Take

Press **R** (or global **Ctrl+Shift+T**) to retry the current take, or **Shift+R** (global **Ctrl+Shift+R**) to leave out only the last 10 seconds and go on. Rewind moves the skipped seconds into an **OUT** row and shows a brief `Left out:` line beside **Export** for about 5 seconds once the skipped length is settled. You can choose [how many seconds](../guides/segments-and-takes.md#rewind).

On macOS, global shortcuts use **Command** in place of **Ctrl** (for example, **Cmd+Shift+T** for Retry). After pressing **R**, record the replacement for about 10 seconds. The earlier Take stays in the project as an **Alternative** backup while the new Take records in the same Segment.

If you want to drop the running Take completely instead of keeping it as an Alternative, press **X** (or click **Discard**). RetakeForge marks the running Take **Discarded** and keeps recording in a new Take inside the same Segment; because cuts happen at keyframes, up to about one second of the mistake can remain at the start of the next Take.

## 5. Record Two More Parts

Press **N** (or click **+ Segment**) to start Segment 2 while OBS keeps streaming, and record for about 10 seconds. Press **N** again to start Segment 3 and record your closing part. Each Segment with at least one **Good** Take becomes a chapter in the exported video.

While recording, you can also:

- Press **M** to drop a marker, or **C** to drop a chapter marker, on the picture arriving at that moment.
- Type a reminder in the **Note** field on the right side of Capture. Notes save automatically with the Take and stay inside RetakeForge when you export.
- Click an earlier Take in the **SEGMENTS** list to preview it while recording continues in the background. Click **PREVIEW ESC** at the top left of the preview, or press **Esc**, to return to the live picture.

![Capture workspace with three Segments, Retry and Discard Take states, a live preview, and a Take note saved while recording.](../../../assets/recording/capture-three-segments.png)

When you finish, click **Stop Streaming** in OBS (or open the **OBS** menu at the top right of RetakeForge and click **Stop stream** if WebSocket control is connected). The preview switches to **NO VIDEO** and shows **The stream stopped. Start streaming in OBS.**

## 6. Review and Choose Your Takes

After the stream stops, click any Take in the **SEGMENTS** list to play it back. Commands act on the Take you opened:

- Press **G** to mark an opened Take **Good** so it is included in the export.
- Press **X** (or click **Discard**) to exclude an opened Take from the export.
- Press **Ctrl+Z** (**Cmd+Z** on macOS) to **Undo**, or **Ctrl+Shift+Z** (**Cmd+Shift+Z** on macOS) to **Redo**. Undo and Redo work while recording is paused, or after streaming in OBS has stopped.

If a Segment has more than one **Good** Take, every **Good** Take in that Segment plays in order in the exported video, and the Segment header shows their combined length. Discard any Take you do not want in the final cut.

## 7. Export to MP4

You can export in either of two ways:

- **Review first in Export-Prep:** Open the **Export** tab (**Ctrl+4** on Windows or Linux, **Cmd+4** on macOS). Check the chapter names and total duration, optionally click Play (or press **Space**) to watch the assembled cut, and click **Export MP4** (or press **E**).
- **Quick Export from Capture:** Click the dropdown arrow beside the **Export** button at the bottom right of Capture and choose **Quick export to MP4…**.

Choose a folder and file name, then click **Save**. RetakeForge checks free disk space before writing, copies every **Good** Take in order without re-encoding, embeds chapter metadata, and shows the saved file name and length at the bottom right.

Open the MP4 in a video player to confirm your chosen Takes and chapters play cleanly before sharing.

## When Something Goes Wrong

- **Disk space running low or full:** RetakeForge warns once per recording when less than about 10 minutes of space remain at the current bitrate. If space drops below 8 MB, recording stops immediately and shows a red banner with the last saved time, such as `Recording stopped because the disk is full. Saved up to 0:09. Make room, then press Start Recording.` Free space on that drive and click **Start Recording** to continue in a new Take without restarting OBS. Footage during the stopped gap is not recorded.
- **Damaged or unreadable project:** If a project file is damaged or unreadable, it stays in **Choose a project** as a card explaining what is wrong. When a readable backup copy exists beside it, click **Open the copy from \<time\>** to open the backup while keeping the damaged file under another name beside it. If no readable backup exists, the card tells you your footage is still on disk and names the project folder.
- **Closing the app while recording:** If you close RetakeForge during a Take, it stops recording first and waits up to about 10 seconds for the disk so the Take keeps everything up to closing. When you reopen RetakeForge, open your project from **Choose a project** and click **Start Recording** if you want to record more.
- **Live preview is stuck or black:** The preview restarts automatically if it stalls. If it still cannot display video while packets are arriving, it shows `Video is arriving. The preview cannot show it.` Your recording continues unaffected.
- **Export says FFmpeg is missing:** Install FFmpeg and restart RetakeForge. See [Installation](./installation.md#runtime-requirements-required-for-prebuilt-installers-and-source-builds).
- **Logs and problem reports:** Open **Help > Report issue (last 60s)...** (**Ctrl+Shift+I** on Windows or Linux, **Cmd+Shift+I** on macOS), or check your daily log files described in [Where to find the logs](./installation.md#where-to-find-the-logs).

## What Just Happened

1. OBS streamed H.264 and AAC over local RTMP to `127.0.0.1:1935`.
2. RetakeForge kept recent encoded GOPs in memory for fast preview and wrote every recorded Take to disk so long recordings are not limited by memory.
3. Retry started a clean Take at a keyframe without deleting the earlier attempt.
4. Export checked available disk space, read one group of pictures at a time to keep memory usage low, and remuxed every Good Take into one MP4 with chapter metadata.

:::note
This version's recording and export workflow has been verified in Linux containers with OBS Studio and synthetic video. It has not yet been tested on a physical Windows PC, on a physical Mac, with a real camera in this version, or in external video editors such as DaVinci Resolve or Premiere. Record an independent backup in OBS on a separate drive for sessions you cannot repeat.
:::

## Next Steps

- Learn how [Segments and Takes](../guides/segments-and-takes.md) organize your recording and how commands target Takes.
- Explore [Keyboard Shortcuts](../guides/keyboard-shortcuts.md) and the full [Hotkey Reference](../reference/hotkeys.md).
- Read [Export Workflow](../guides/export-workflow.md) for chapter promotion, Quick Export, and media backends.
- Understand [The Forge Layout](../guides/the-forge-layout.md) to navigate the workspace.
