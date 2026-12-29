---
title: Export Workflow
description: Export Good Takes into one chaptered MP4 using Export-Prep or Quick Export without re-encoding.
---

RetakeForge combines every **Good** Take in your project into one MP4 file in Segment and Take order. It copies the encoded H.264 video and AAC audio without re-encoding, so the original video quality stays unchanged.

## Quick Export from Capture

To export without leaving **Capture**, click the dropdown arrow beside the orange **Export** button at the bottom right of the Action Bar and choose **Quick export to MP4…**. The menu opens above the Action Bar even in the smallest supported window (800 by 500). You can also move through the menu with the **Up** and **Down** arrow keys, press **Enter** to choose an item, or press **Esc** to return to the button.

Choose a destination folder and file name, then click **Save**.

## Reviewing in Export-Prep

Click **Export** in the top bar (or press **Ctrl+4** on Windows or Linux, **Cmd+4** on macOS) to open **Export-Prep** before writing a file:

- **Assembled preview:** Click the Play button (or press **Space**) to watch every **Good** Take back to back. Click any block in the timeline strip to seek there, hover for keyframe thumbnails, or press **Esc** to close the preview.
- **Include an Alternative Take:** Kept **Alternative** Takes appear as dashed chips (`+ include`) in their Segment lane. Click one to mark it **Good** and include it in that exact spot.
- **Edit chapter titles:** Click any Segment's chapter title input to rename it. Editing a Segment chapter title also renames the Segment in the project.
- **Promote markers to chapters:** Click `promote "..." to chapter` on a marker row, or select a marker with **J**/**K** (**Down**/**Up**) and press **P**. Chapter markers added with **C** while recording appear already promoted with an empty title box so you can name them before exporting. Click the `✕` button or press **P** again to unpromote a marker.
- **Copy Segment names:** Click **Copy chapters** to copy the Segment chapter names (one per line, without timestamps or promoted markers) to your clipboard.
- **Export MP4:** Click **Export MP4** (or press **E**), choose a folder and file name, and click **Save**. When export completes, the status line at the bottom right displays the file name and video length, for example `Exported tutorial.mp4 (0:16)`.

![Export-Prep showing three Segments, an Alternative Take with an include button, a promoted chapter marker row, and the Output summary with Export MP4.](../../../assets/recording/export-prep-chapters.png)

## Chapters in the Exported MP4

RetakeForge embeds standard MP4 chapter metadata automatically:

- Each Segment with at least one **Good** Take becomes a chapter starting at the first picture of that Segment.
- Each promoted marker becomes a chapter at the picture where it was placed.
- If a promoted marker and a Segment start at the same moment, the chapter uses the Segment's name.

Chapter timestamps and playback have been checked with FFmpeg and `ffprobe` on Linux. Exported MP4 files and chapters have not yet been tested in DaVinci Resolve, Premiere, or other video editors with this version, so check your exported file in your target player or editor before sharing it.

## Space Checks, Memory Use, and Safety

- **Empty project check:** If there are no **Good** Takes with footage, both **Export-Prep** and **Quick Export** display `Nothing to export. Record a Take or mark one Good.` before opening the Save dialog.
- **Free disk space check:** Before writing video, RetakeForge checks free space on the drive holding your recordings (where it writes its temporary working file instead of the system temp folder) and on the chosen destination drive. If either drive lacks space, export stops before writing and names the drive, how much space it needs, and how much is free.
- **Low memory usage during long exports:** Export reads one group of pictures (about one second) at a time instead of loading the entire project into memory. You can export while another recording is running without stalling the recording.
- **Takes with different OBS settings:** If you export **Good** Takes recorded with different OBS settings (such as different resolutions), RetakeForge still exports the file and shows a warning banner: `These Takes were recorded with different OBS settings. Parts of the video may not play. Check it before you share it.`
- **Damaged footage or failed export:** If recorded footage cannot be read, export stops with a clear message and saves no video. Any existing video with the same file name stays untouched.
- **Closing during export:** Closing RetakeForge while an export is running stops the export and removes its unfinished files. If the app crashes during an export, working files beside your recordings are removed on the next start, while an unfinished file beside your output folder remains inside a hidden folder starting with `.retakeforge-export`.

## Export Mode

RetakeForge currently exports only with **Codec Copy** (remuxing without re-encoding). Because cuts happen on keyframe boundaries, configure [OBS Studio](../getting-started/obs-setup.md) with a 1-second keyframe interval and zero B-frames.

## Media Backend

Open **Settings > Media backend** (**Ctrl+,** on Windows or Linux, **Cmd+,** on macOS) to choose what creates MP4 exports and keyframe thumbnails:

- **FFmpeg program (default):** Uses the `ffmpeg` program on your `PATH`.
- **ArtCraft (Experimental):** A pure-Rust backend included in default builds (`craft-media` MP4 writer and `craft-video`/`craft-audio` decoders). RetakeForge checks its result and falls back to the FFmpeg program if a check fails. With ArtCraft, the final chapter can end a few tens of milliseconds late and audio timestamps can differ by less than 1 ms. Transcript audio always uses the FFmpeg program.
- **FFmpeg built in:** Available only in local Linux development builds started with `bun run tauri:dev:libav`. Release builds do not include it.

## Planned Export Features

The following export options are planned for future releases and are not implemented yet:

- **Output settings dialog:** The **Output settings** button in Export-Prep currently shows "Output settings coming soon".
- **Editor interchange files:** Exporting project timelines as FCPXML, EDL, AAF, or Premiere XML.
- **Experimental Boundary Re-encode:** Re-encoding only the frames near each cut boundary for frame-accurate joins when B-frames are enabled.

See [Export Modes architecture](../architecture/export-modes.md) for the technical pipeline.
