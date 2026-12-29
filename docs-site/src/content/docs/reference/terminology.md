---
title: Terminology
description: A guide to video encoding, workspace controls, and recording terms in RetakeForge.
---

## Video Encoding

**GOP (Group of Pictures):** A sequence of frames starting with a keyframe. RetakeForge buffers, writes, previews, and cuts video in whole GOP units.

**Keyframe / I-Frame:** A complete, standalone video frame that can be decoded independently. Every GOP starts with a keyframe.

**P-Frame:** A predicted frame that references earlier frames. Smaller than a keyframe.

**B-Frame:** A bidirectional frame that references both past and future frames. Disable B-frames in OBS for clean codec-copy cuts.

**Remuxing (Codec Copy):** Copying encoded video and audio packets into a new container file without decoding or re-encoding them. Cuts occur only at keyframe boundaries.

**Re-encoding:** Decoding frames and encoding them again. Required for exact frame-level cuts and much slower than remuxing.

**PTS (Presentation Timestamp):** The timestamp saying when a frame should be displayed.

**Container vs Codec:** The container is the file format (such as MP4 or FLV), and the codec is the compression format inside it (such as H.264 video or AAC audio).

## Application Concepts

**Workspace:** A group in **Choose a project** holding one or more Projects.

**Project:** One recording's worth of Segments, Takes, markers, notes, and settings. Saved as one JSON file on disk (with a backup copy), referencing recorded footage stored in disk spool files.

**Segment:** A named section of your video (such as "Intro" or "Closing") that holds one or more Takes. Each Segment with at least one **Good** Take becomes a chapter on export.

**Take:** One recording attempt inside a Segment. Each Take references a range of recorded GOPs without copying the underlying video data.

**Keep-status:** Whether a Take is included in the exported video: **Good** (included in the cut), **Alternative** (kept as a backup when you Retry), **Discarded** (excluded by you), **Superseded**, or **Left out** (the seconds that Rewind left out). Multiple **Good** Takes can coexist in one Segment. See [Take States](../guides/segments-and-takes.md#take-states) for the full table.

**The cut:** The assembled output containing every **Good** Take concatenated in Segment and Take order.

**Recording take:** The single Take currently growing from live capture. It displays a red **REC** badge while recording (or **PAUSE** while paused).

**Anchor:** The place where live capture inserts the next Take (at a Segment level or after a specific Take).

**Marker:** A typed, timestamped annotation attached to a Take (**Note**, **Highlight**, **Chapter**, **Retry from here**, or **Cut here**). In Capture's Take Inspector, click a marker's label to rename it inline; markers with a bound behavior also show a run button on hover.

**Tag:** A label for organizing Segments or Takes.

**Ring Buffer:** In-memory storage holding the most recent GOPs for quick preview and rewind. Recorded Takes are also written to disk spools so long recordings are not limited by memory.

**EDL (Edit Decision List):** The derived list of **Good** Takes and chapters that defines what gets exported. Also the name of an external editor interchange format.

## UI Components

**The Forge:** The four-mode Creator workspace shell (**Capture**, **Cull**, **Review**, **Export**).

**Viewport:** The video panel showing either the live OBS preview (about one keyframe interval plus a second behind OBS) or playback of an opened Take.

**Segment Browser (`SEGMENTS`):** The left-hand list of Segment Cards holding their Take rows.

**Segment Card:** The container for one Segment, showing its name, Take count, combined **Good** Take length, and Take rows.

**Take Row:** One Take inside a Segment Card, displayed as a duration bar by default or as a keyframe **Filmstrip** (configurable in **Settings > Appearance > Take row density**).

**Mode:** One of the four top-level workflow tabs: **Capture** (Capture-Edit), **Cull** *(experimental)*, **Review** *(experimental)*, and **Export** (Export-Prep), switched with **Ctrl/Cmd+1** through **Ctrl/Cmd+4**. **Compare** (side-by-side A/B Takes) opens as an overlay inside **Review**.

**Transport / Timeline:** The playback scrubber below the Viewport in **Capture** when previewing a Take, or the assembled-cut strip across the top of **Export-Prep**.

**Zone / Layout (Legacy prototype only):** Draggable zone borders and saved layout presets (**F5**, **F6**, **F7**) exist only in the retained legacy prototype (`?ui=legacy`). In **The Forge**, resize the Viewport column with the **S**/**M**/**L** presets or **Manual resize** in the Viewport **⋯** menu.

## Actions

**+ Take (`T`):** Keep the current Take as **Good** and start another **Good** Take in the same Segment.

**Retry (`R`):** Mark the currently recording Take as **Alternative** (kept backup) and start a fresh Take in the same Segment.

**New Segment (`N`):** Close the current Take, create the next Segment, and begin recording into it.

**Good (`G`) / Discard (`X`):** Change the keep-status of the Take currently opened in Capture, or else the Take currently recording. Pressing **Discard** while recording marks the running Take **Discarded** and continues recording in a new Take inside the same Segment.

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
