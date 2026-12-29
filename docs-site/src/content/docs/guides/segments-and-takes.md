---
title: Segments and Takes
description: Learn how Segments organize your content and Takes represent recording attempts.
---

RetakeForge is not a traditional timeline editor. Instead of a single continuous recording, your project is organized into **Segments** and **Takes**.

## Segments

A Segment is a section of your recording, such as "Intro", "Main Point", or "Closing".

- Segments are ordered sequentially and each Segment with at least one **Good** Take becomes a chapter marker on export.
- Segments are auto-numbered by default ("Segment 1", "Segment 2").
- Click a segment name inline to rename it at any time.

Press **N** (or click **New Segment**) to start a new segment while recording.

## Takes

A Take is one recording attempt within a Segment. Stumbled on a line? Retry it to start a fresh Take without deleting your earlier attempt.

- Takes are listed inside their Segment.
- Every **Good** Take in a Segment is included in the export in order, so a Segment can contain multiple Good parts.
- Takes are metadata pointers into the buffer and disk spool, not separate copies of the video data.

### Take States

In the UI, shipping takes are labeled **Good** (stored as `active` in project JSON).

| State (UI) | Meaning | Exported? |
|-------|---------|-----------|
| **Recording** | Currently being captured | Depends on keep-status once stopped |
| **Good** (`active`) | Selected for export (default for new takes) | Yes |
| **Alternative** | Kept as backup, not in the cut | No |
| **Superseded** | Replaced by a retry | No |
| **Discarded** | User rejected | No |
| **Left out** (`abandoned`) | The seconds that Rewind left out | No |

### How States Change

- **+Take (T):** Start a new Good Take in the same Segment without replacing earlier Good Takes.
- **Retry (R):** Start a fresh Take and mark the previous attempt Superseded.
- **Rewind (Shift+R):** Leave out the last seconds of the running Take and go on recording. See below.
- **Good (G) / Discard (X):** Change a Take's keep-status without deleting recorded GOPs.

### Rewind

You stumbled in the last sentence, and everything before it was good. Press **Rewind** and say the sentence again.

- The part before stays Good. The last seconds become a row of their own, marked **OUT**, and a new Take goes on behind it. The video goes from the first part straight to the new one.
- You choose the seconds in **Settings > Buffer > Default rewind jump**: 5, 10, 15 or 30.
- A cut is only possible at a keyframe, so Rewind can leave out up to one keyframe interval more. The new part begins with the next keyframe after the press. With the recommended interval of 1 second, wait a second before you speak.
- If the Take is shorter than that, it begins again. The same goes for the part after an earlier Rewind, so a second stumble does not cost the good part before it.
- To go further back, press again within 2 seconds. Each press adds the same number of seconds.
- Rewind never goes past a pause or into another Take. While paused, it leaves out the last seconds before the pause.
- Markers in the seconds that are left out do not go into the video.
- Nothing is deleted. After you stop the stream, **Undo** puts the seconds back.

## The Mental Model

Think of it like a **playlist builder with drafts**, not Premiere or DaVinci Resolve. You assemble content sections and keep the Good takes for each one.

```text
Project
├── Segment 1: "Intro"
│   ├── Take 1 (Superseded)
│   ├── Take 2 (Good) <- exported
│   └── Take 3 (Discarded)
├── Segment 2: "Main Topic"
│   ├── Take 1 (Good) <- exported
│   └── Take 2 (Good) <- exported
└── Segment 3: "Closing"
    ├── Take 1 (Superseded)
    └── Take 2 (Good) <- exported
```

The export output concatenates every Good Take in segment order: Segment 1 Take 2, Segment 2 Take 1 and Take 2, and Segment 3 Take 2.
