---
title: Common Workflows
description: Common ways to record, retry, and export videos with RetakeForge.
sidebar:
  order: 0
---

RetakeForge supports several Creator recording workflows built around OBS Studio.

## Desk Recording (OBS to RetakeForge)

This is the main Creator workflow. OBS captures your screen, camera, and microphone, and streams them locally to RetakeForge.

1. Configure OBS to stream to `rtmp://localhost:1935/live` with 1-second keyframes and zero B-frames ([OBS Setup](../getting-started/obs-setup.md)).
2. Open a project in RetakeForge, click **Start Streaming** in OBS, and then click **Start Recording** in RetakeForge once the live picture appears.
3. Record your parts using **+ Segment** (**N**) for new chapters, **Retry** (**R**) or **Discard** (**X**) when you stumble, **M** or **C** for markers and chapters, and the **Note** field for reminders.
4. Stop streaming in OBS, review or choose Takes if needed, and export one chaptered MP4 ([Export Workflow](./export-workflow.md)).

**Useful for:** Tutorials, screencasts, talking-head videos, demos, and presentations.

## Fast Recording and Quick Export

When you already know your final Takes are good and want to skip **Export-Prep**:

1. Click **Start Streaming** in OBS, then click **Start Recording** in RetakeForge.
2. Press **R** to redo a stumbling Take (keeping the old one as an Alternative) or **X** to discard the running Take and keep recording in a new Take.
3. When you finish, click the arrow beside **Export** in the bottom right of Capture and choose **Quick export to MP4…**.
4. Check the saved MP4 in a video player before sharing it.

**Useful for:** Short updates, quick demos, and single-pass recordings.

## Phone Camera Through OBS

You can use your phone as a camera source inside OBS on your computer and record through RetakeForge using the same controls. See [Stream from Your Phone](./phone-streaming.md).

## Planned Workflows

The following workflows are planned for future releases and are not implemented yet (see the [Roadmap](../roadmap.mdx)):

| Feature | Status | Description |
|---------|--------|-------------|
| File Import | Planned | Bring already-recorded phone or camera video files into a project |
| Watch Folder | Planned | Import recordings automatically from a monitored folder |
| Project Bundles | Planned | Package a project and footage to transfer between computers |
| Creator Phone Companion | Planned | Trigger Creator markers from a phone on the same network |
| Multi-Input RTMP | Planned | Receive multiple simultaneous RTMP streams with separate buffers |
