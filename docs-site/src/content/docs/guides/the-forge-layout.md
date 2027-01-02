---
title: The Forge Layout
description: How the project picker, four workflow modes, top bar, and Capture panels fit together in RetakeForge.
---

When you open RetakeForge in Creator Mode, you start on the **Choose a project** screen (with the **Welcome to RetakeForge** setup guide shown on first launch, and available again via **Setup guide** at the top right). If a project file is damaged or cannot be read, it stays on **Choose a project** as a card explaining what is wrong, with **Open the copy from \<time\>** when a readable backup copy exists beside it (keeping the damaged file beside it) or naming its folder so you can find your footage. Once you open a project, RetakeForge shows its four-mode workspace called **The Forge**.

## Top Bar and Four Workflow Modes

The top bar contains the RetakeForge mark (click to return to **Choose a project**), your editable project name, the **File**, **Edit**, **View**, and **Help** menus, the mode tabs, **Library**, and status controls on the right (**Undo**, **Redo**, **Settings**, `saved` autosave indicator, video status pill **LIVE VIDEO** or **NO VIDEO**, and the **OBS** menu).

Switch modes from the top bar, with **Ctrl+1** through **Ctrl+4** (**Cmd+1** through **Cmd+4** on macOS), or with **[** and **]**:

| Tab Label | Full Mode Name | Shortcut | Purpose |
|-----------|----------------|----------|---------|
| **Capture** | Capture-Edit | `Ctrl/Cmd+1` | Primary workspace for live capture, retakes, markers, notes, and Take preview |
| **Cull** `EXP` | Cull *(experimental)* | `Ctrl/Cmd+2` | Grid triage of Takes across Segments |
| **Review** `EXP` | Review *(experimental)* | `Ctrl/Cmd+3` | Single-Take view and side-by-side Compare overlay |
| **Export** | Export-Prep | `Ctrl/Cmd+4` | Assembled cut preview, chapter editing, marker promotion, and MP4 export |

The primary creator flow uses **Capture** and **Export**. Clicking **Library** opens the Library overlay for the currently open project's Takes (trims made there do not apply when you export the project); click **Back to Forge** or press **Esc** to return.

## Capture Workspace

**Capture** brings live recording and quick Take review into one view:

| Panel | Purpose |
|-------|---------|
| **Segment Browser** (`SEGMENTS`) | Segment cards with Take rows, state badges, combined Good Take duration, inline rename, drag reorder, and delete confirmation |
| **Viewport and Transport** | Live preview from OBS (running about one keyframe interval plus a second behind OBS) or playback of an opened Take with **PREVIEW ESC** at top left, **Start Recording** when video arrives before recording begins, scrubber, and frame-step popover |
| **Take Inspector** | Current Take header, auto-saving **Note** box, transcript controls (where available), and editable **Markers in this take** list |
| **Action Bar** | Default visible buttons for **Rewind**, **+ Segment**, **+ Take**, **Retry**, **Discard**, **Marker**, **Label** (disabled), **Pause**/**Resume**, and the **Export** split button (with **Quick export to MP4…** in its menu). After a **Rewind**, a brief `Left out:` line appears beside **Export** for about 5 seconds once the skipped length is settled. **Good** and **Chapter** are hidden from the bar by default and can be enabled in **Settings > Action bar**; their hotkeys (**G** and **C**) always work in Capture |

Use the **⋯** button at the top right of the Viewport to pick a column size preset (**S**, **M**, **L**), force aspect ratio, toggle the stats overlay, or enter **Manual resize** mode to drag the divider between the Segment Browser and the right column. Click the expand icon beside **⋯** to enter theater mode (**Esc** exits).

RetakeForge works best in a window of at least 800 by 500 pixels. On a small screen with large display scaling, the window can be as short as 360 pixels, and you scroll the side panels to reach everything. At smaller window sizes, the live preview keeps its picture, the Action Bar scrolls horizontally while keeping **Export** pinned on the right, and the **Export** dropdown menu opens upward above the bar.

:::note
Draggable zone borders, layout presets (**F5**, **F6**, **F7**), and the Layout Editor (**E**) belong only to the retained legacy layout prototype (`?ui=legacy`). In the default Forge workspace, **E** runs **Export MP4** when you are in **Export-Prep**.
:::

## Planned Layout Capabilities

Pop-out module windows and a Creator Mode phone companion panel are planned for future releases. See the [Roadmap](../roadmap.mdx) for current priorities.
