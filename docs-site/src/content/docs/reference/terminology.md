---
title: Terminology
description: A guide to video encoding, workspace controls and recording terms in RetakeForge.
---

## Video Encoding

**GOP (Group of Pictures):** A sequence of frames starting with a keyframe. The atomic unit in RetakeForge's buffer.

**Keyframe / I-Frame:** A complete, standalone video frame. Can be decoded independently. First frame of every GOP.

**P-Frame:** Predicted frame that references previous frames. Smaller than keyframes.

**B-Frame:** Bidirectional frame referencing past and future frames. Recommended to disable for RetakeForge.

**Remuxing (Codec Copy):** Copying encoded data to a new container without re-encoding. Fast and lossless, but cuts only at keyframe boundaries.

**Re-encoding:** Decoding and encoding again. Required for frame-level cuts. Expensive.

**PTS (Presentation Timestamp):** Timestamp indicating when a frame should be displayed. Used as GOP identifier.

**Container vs Codec:** Container = file format (MP4, FLV). Codec = compression algorithm (H.264, AAC).

## Application Concepts

**Workspace:** A folder holding one or more Projects plus shared tags and settings.

**Project:** One recording's worth of content (segments, takes, markers, settings). The top-level unit you open and export. Saved as one JSON file. (Older docs called this a "Session"; "Session" now means the ephemeral in-memory state of the open project.)

**Segment:** A logical content section (e.g., "Intro", "Chapter 1"). Holds a sequence of one or more Takes.

**Take:** One recording attempt within a Segment. References GOPs via a buffer range.

**Keep-status:** A take's disposition: **Good** (ships in the cut), **Alternative** (kept backup, not in the cut), or **Discarded**. Many Good takes can coexist in a segment.

**The cut:** The assembled output: every Good take, in segment order, concatenated.

**Recording take:** The single take currently being grown by live capture. It shows a REC indicator and is labeled Good/Alternative/Discarded after the fact, not during.

**Anchor:** Where live capture inserts new takes (a segment-level "record here" and a take-level "insert here").

**Marker:** A typed, timestamped annotation on a take (Note, Highlight, Chapter, Retry from here, Cut here). Its popover opens on click (Jump / Edit).

**Tag:** A workspace-scoped label on segments or takes.

**Ring Buffer:** In-memory storage of GOPs. Oldest GOPs evicted when capacity is reached.

**EDL (Edit Decision List):** A non-destructive description of the cut, derived (never stored). Also the name of a skip-style interchange export format.

## Take States

The user-facing word for a shipping take is **Good** (the data model's stable key is `active`).

| State (UI) | Ships? | Description |
|-------|-------------|-------------|
| Recording | Depends on keep status | The Take is still growing (REC). |
| **Good** | Yes | A keeper. Ships in the cut. Takes are born Good by default. |
| Alternative | No | Kept as a backup, not in the cut |
| Discarded | No | User rejected |
| Superseded | No | System: replaced by a Retry |
| Abandoned | No | System: stream stopped mid-take |

## UI Components

**The Forge:** The entire app workspace. One surface, no page switches.

**Zone:** A resizable region of The Forge separated by draggable borders.

**Module:** A first-class UI component (Viewport, Segment Browser, Action Bar, etc.).

**Layout:** A stored configuration of module positions, zone sizes, and thresholds.

**Viewport:** The video panel shows either the live feed or a preview of a Take.

**Segment Browser (Segment Explorer):** The list of Segment Cards, each holding its Takes.

**Segment Card:** The visual container for one Segment.

**Take Row:** One Take within a Segment Card. May render as a duration bar or a keyframe **Filmstrip**.

**Mode:** One of the four top-level workflow surfaces: **Capture-Edit**, **Cull**, **Review**, **Export-Prep** (switch with Ctrl/Cmd+1-4). **Compare** (A/B two takes) is a sub-view of Review, not a separate mode.

**Timeline:** The unified timeline component. Shows one clip (take-scale, the Capture-Edit transport) or the assembled cut (cut-scale, Export-Prep).

## Actions

**+Take:** Add a new part to the current Segment. The prior take stays Good (no supersede).

**Retry:** Create a fresh Take. The previous take becomes an Alternative (kept) or is Discarded.

**New Segment:** Close the current Take, create the next Segment with a new Take.

**Good / Discard:** Set the previewed take's keep-status. Good ships it; Discard files it. (Takes are Good by default, so most flows never need the Good button.)

## RetakeForge Replay

These are the words you see on screen in RetakeForge Replay:

**Start the delay:** Holds the current moment on the start screen so you can set how late the TV picture should play.

**Play from here:** Starts **Live Delay** from the held moment. The time you waited (from 4 to 45 seconds) becomes the delay.

**Same as before:** Appears on the start screen after a previous run and starts **Live Delay** by itself with that same delay length.

**Live Delay:** Continuous delayed playback of your camera or OBS feed.

**Look-Back:** Temporary rewind, pause, or slow motion (`0.5x`, `0.25x`) inside the rolling buffer. Watching in Look-Back never saves anything, and Replay returns to **Live Delay** by itself after 60 seconds without input.

**Save:** Copies the marked clip from the buffer to your computer without stopping **Live Delay**. By default it keeps the last 6 seconds, and you can adjust the strip to keep up to 12 seconds. Wait for **Saved clip** in the corner before counting a clip as kept.

**Saved clips:** The clips kept on this computer. Open **Saved clips** from the start screen, from the top right during playback on a private screen, or from the **Back** menu.

**Undo:** The button at the bottom right (or **Back** for about 10 seconds after a press) that takes back your last start, play, stop, or return to Live Delay.

**Use a phone as the remote:** The window under the three dots menu on the start screen that pairs a phone on your local Wi-Fi to control playback and press **Save**.

**Packs:** Optional add-ons in **Saved clips** (Linux only in alpha), such as Diving Forge, that add sport-specific labels and filters.

## Abbreviations

| Abbrev | Full Term |
|--------|-----------|
| GOP | Group of Pictures |
| PTS | Presentation Timestamp |
| EDL | Edit Decision List |
| RTMP | Real-Time Messaging Protocol |
| FLV | Flash Video |
| H.264 | Video codec (also called AVC) |
| AAC | Advanced Audio Coding |
