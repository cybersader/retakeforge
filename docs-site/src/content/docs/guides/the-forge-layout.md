---
title: The Forge Layout
description: How the Workspace Picker, four workflow modes, and Capture-Edit panels fit together in RetakeForge.
---

When you open RetakeForge in Creator Mode, you start on the **Workspace Picker**, where you create or open a project. Once a project is open, RetakeForge uses a four-mode workspace shell called **The Forge** (`AppFrame`).

## Four Workflow Modes

Switch modes from the top bar, with **Ctrl/Cmd+1** through **Ctrl/Cmd+4**, or with **[** and **]**:

| Mode | Shortcut | Purpose |
|------|----------|---------|
| **Capture-Edit** | `Ctrl/Cmd+1` | Primary workspace for live capture, retakes, markers, and quick take preview |
| **Cull** *(experimental)* | `Ctrl/Cmd+2` | Fast take triage across segments |
| **Review** *(experimental)* | `Ctrl/Cmd+3` | Playback review and side-by-side take comparison |
| **Export-Prep** | `Ctrl/Cmd+4` | Assembled cut preview, chapter editing, marker promotion, and MP4 export |

The primary creator flow today is **Capture-Edit** into **Export-Prep**.

## Capture-Edit Workspace

**Capture-Edit** brings the core recording and curation tools into one view:

| Panel | Purpose |
|-------|---------|
| **Segment Browser** | Segment cards with take rows, keep-status badges, and recording anchor selection |
| **Viewport** | Live feed during capture, or take preview with frame-step scrubbing (`Left` / `Right`) |
| **Take Inspector** | Details, markers, and keep-status actions for the focused take |
| **Action Bar** | Capture controls for New Segment, +Take, Retry, Rewind, Pause, markers, and Quick Export |

You can adjust the viewport size preset or use the manual resize handle to give more room to the viewport or segment list.

:::note
Draggable zone borders, layout presets (**F5** / **F6** / **F7**), and the Layout Editor (**E**) belong only to the retained legacy layout prototype (`?ui=legacy`). In the default Forge workspace, **E** runs **Export MP4** when you are in Export-Prep.
:::

## Planned Layout Capabilities

Pop-out module windows and a Creator Mode phone companion panel are planned for future releases. See the [Roadmap](../roadmap.mdx) for current priorities.
