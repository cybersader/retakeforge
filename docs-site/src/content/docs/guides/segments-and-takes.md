---
title: Segments and Takes
description: Learn how Segments organize your recording, how Takes track attempts, and how Capture commands target Takes.
---

RetakeForge organizes your project into **Segments** and **Takes** while you record, so you can redo parts and choose what goes into the final video without cutting a single long timeline file.

## Segments

A Segment is a section of your recording, such as "Intro", "Main Point", or "Closing".

- Segments appear in order in the **SEGMENTS** list, and each Segment with at least one **Good** Take becomes a chapter in the exported MP4.
- New Segments are numbered automatically ("Segment 1", "Segment 2").
- Click a Segment's name or focus the rename pencil button to rename it at any time.
- Each Segment header displays the combined length of all **Good** Takes inside it, matching **Export-Prep**.

Press **N** (or click **+ Segment** in the Action Bar) to start a new Segment while recording.

## Takes

A Take is one recording attempt inside a Segment. When you stumble on a line, you can start a fresh Take while keeping your earlier attempt in the project.

- Takes are listed inside their Segment.
- Every **Good** Take in a Segment is included in the export in order, so a Segment can hold multiple **Good** parts.
- Takes store ranges referencing the recorded footage written to disk, so creating or changing Takes never duplicates video files.

### Take States

In the interface, Takes that ship in the export are labeled **Good** (stored as `active` in project JSON). You can customize state display names in **Settings > Take states**.

| State (UI) | Meaning | Exported? |
|-------|---------|-----------|
| **Recording** (`REC`) | Currently being captured | Included once stopped unless discarded or replaced |
| **Good** (`active`) | Selected for export (default for new Takes) | Yes |
| **Alternative** | Kept as a backup when you press **Retry** | No |
| **Superseded** | Older system state for a replaced Take | No |
| **Discarded** | Rejected with **Discard** (**X**) | No |
| **Left out** (`OUT`) | The seconds that **Rewind** left out | No |

### How States Change

- **+ Take (T):** Keep the current Take as **Good** and start another **Good** Take in the same Segment.
- **Retry (R):** Start a fresh Take in the same Segment and mark the previous attempt **Alternative** so it stays available as a backup.
- **Rewind (Shift+R):** Leave out the last seconds of the running Take and go on recording. See below.
- **Good (G) / Discard (X):** Change a Take's keep-status without deleting recorded footage.

### Rewind

You stumbled in the last sentence, and everything before it was good. Press **Rewind** and say the sentence again.

- The part before stays Good. The last seconds become a row of their own, marked **OUT**, and a new Take goes on behind it. The video goes from the first part straight to the new one.
- You choose the seconds in **Settings > Buffer > Default rewind jump**: 5, 10, 15 or 30.
- A cut is only possible at a keyframe, so Rewind can leave out up to one keyframe interval more. The new part begins with the next keyframe after the press. With the recommended interval of 1 second, wait a second before you speak.
- If the Take is shorter than that, it begins again. The same goes for the part after an earlier Rewind, so a second stumble does not cost the good part before it.
- To go further back, press again within 2 seconds. Each press adds the same number of seconds.
- Rewind never goes past a pause or into another Take. While paused, it leaves out the last seconds before the pause.
- As soon as the length is known, a line beside **Export** says how much was left out, for example `Left out: 11 seconds`. It stays for about 5 seconds. In a small window with no room for it, look at the **OUT** row.
- You can press Rewind as soon as **REC** shows, also before the first Take is in the list. The seconds since Start are then left out.
- Markers in the seconds that are left out do not go into the video.
- Nothing is deleted. While recording is paused or after you stop the stream, **Undo** puts the seconds back.

## Which Take a Command Acts On

In **Capture**, commands that do not belong to a specific row (**Good**, **Discard**, **Marker**, and **Chapter**) act on the Take currently shown on the page:

1. If you opened a Take by clicking it in the **SEGMENTS** list, commands act on that opened Take.
2. Otherwise, if a Take is currently recording, commands act on the recording Take.
3. If no Take is open and nothing is recording (or if the opened Take was deleted), no Take is changed and a short message in the bottom Action Bar explains why.

Clicking a Segment header selects that Segment in the list for navigation, and never redirects **Good**, **Discard**, **Marker**, or **Chapter** to one of its Takes.

### Discard While Recording

Pressing **X** (or clicking **Discard**) while a Take is recording marks the running Take **Discarded** and immediately continues recording in a new Take inside the same Segment (even if you moved that Segment earlier). Because cuts happen at keyframes, continuing to record after **Discard** can keep up to about one second of the mistake at the beginning of the next Take, while stopping the stream right after **Discard** discards that short remainder so the end of a mistake does not become a **Good** Take. If you discard a Take that had already ended, no other Take changes.

![Segment 1 showing an Alternative backup and a Good Take, and Segment 2 showing a Discarded Take followed by a live Take with a chapter marker in the Take Inspector.](../../../assets/recording/takes-retry-discard-marker.png)

### Markers, Chapters, and Notes

- **Markers (M) and Chapters (C):** While recording, pressing **M** or **C** attaches the mark to the picture arriving at the moment of the press. When you have an older Take open in the preview, the mark is placed at the preview player's current position.
- **Take Notes:** The **Note** field in the right-hand Take Inspector saves automatically as you type or leave the field. Notes stay attached to that Take, support **Undo** while recording is paused or after streaming stops, and stay inside RetakeForge without appearing in the exported video.

### Undo, Redo, and Deleting Takes

- **Undo (Ctrl+Z / Cmd+Z) and Redo (Ctrl+Shift+Z / Cmd+Shift+Z):** Available while recording is paused, or after streaming in OBS has stopped. Trying to undo or redo while actively recording displays `Undo and Redo work while recording is paused, or after you stop streaming in OBS.` Undoing an edit preserves footage recorded after the undone step, and an opened Take stays selected across Undo.
- **Deleting a Take:** Hover over a non-recording Take row, click the trash icon, and click **Delete?** within 2.5 seconds to confirm. Deleting removes the Take from the project and can be undone while recording is paused or after stopping the stream.

## Recording Safety

- **Low disk space hint:** Once per recording, RetakeForge shows a warning banner when the drive has room for less than about 10 more minutes at the current bitrate.
- **Full disk stop:** When less than 8 MB remain free, RetakeForge stops recording immediately so the project file can still be saved cleanly. A red banner explains why and up to which time footage was saved, for example `Recording stopped because the disk is full. Saved up to 0:09. Make room, then press Start Recording.` Free space and click **Start Recording** to begin a new Take while OBS keeps streaming.
- **Closing the app while recording:** Closing RetakeForge ends the active recording first and waits up to about 10 seconds for the disk to finish writing, so the Take keeps everything recorded up to closing.

## Export Order Example

Every **Good** Take is concatenated in Segment and Take order:

```text
Project
├── Segment 1: "Intro"
│   ├── Take 1 (Alternative)
│   ├── Take 2 (Good) <- exported
│   └── Take 3 (Discarded)
├── Segment 2: "Main Topic"
│   ├── Take 1 (Good) <- exported
│   └── Take 2 (Good) <- exported
└── Segment 3: "Closing"
    ├── Take 1 (Alternative)
    └── Take 2 (Good) <- exported
```

This project exports Segment 1 Take 2, Segment 2 Take 1 and Take 2, and Segment 3 Take 2 as one MP4 file with chapters for "Intro", "Main Topic", and "Closing".
