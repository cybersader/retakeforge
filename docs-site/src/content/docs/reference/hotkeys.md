---
title: Hotkey Reference
description: Complete keyboard shortcut reference tables for RetakeForge on Windows, Linux, and macOS.
---

Every default key in this reference matches the current app code. Rebind in-app keys or promote eligible commands to global shortcuts in **Settings > Hotkeys** (**Ctrl+,** on Windows or Linux, **Cmd+,** on macOS). For how shortcut scope, preview playback, and Wayland portals work, see [Keyboard Shortcuts](../guides/keyboard-shortcuts.md).

## Capture (In-App and Global Defaults)

On macOS, **Ctrl** in the chords below is **Cmd** (**Cmd+Shift+T**, **Cmd+Shift+R**, **Cmd+Shift+P**, **Cmd+Shift+M**). Local Capture keys (**N**, **T**, **R**, **Shift+R**, **G**, **X**, **M**, **C**, **L**) fire only while **Capture** is visible. Global shortcuts work from any page or while another app such as OBS is focused.

| Shortcut | Action |
|----------|--------|
| **N** | New segment |
| **T** | New take in current segment |
| **R** or **Ctrl+Shift+T** (global) | Retry (start fresh take) |
| **Shift+R** or **Ctrl+Shift+R** (global) | Rewind: leave out the last seconds and go on recording |
| **Space** or **Ctrl+Shift+P** (global) | Pause or resume capture (local Space toggles preview playback when previewing in Capture or Export-Prep) |
| **M** or **Ctrl+Shift+M** (global) | Drop marker on opened or recording take |
| **C** | Drop chapter marker on opened or recording take |
| **G** | Mark opened or recording take as Good |
| **X** | Discard opened or recording take |
| **L** | Label moment (currently unavailable: "Labels are not available yet.") |

Additional Capture actions have no default key and can be bound (in-app or global) in **Settings > Hotkeys**: **Start capture**, **Pause capture**, and **Resume capture**.

## Global, Navigation, and App

| Windows / Linux | macOS | Action |
|-----------------|-------|--------|
| **Ctrl+1** | **Cmd+1** | Go to Capture-Edit |
| **Ctrl+2** | **Cmd+2** | Go to Cull (experimental) |
| **Ctrl+3** | **Cmd+3** | Go to Review (experimental) |
| **Ctrl+4** | **Cmd+4** | Go to Export-Prep |
| **[** | **[** | Previous mode |
| **]** | **]** | Next mode |
| **Ctrl+Z** | **Cmd+Z** | Undo (available after OBS stops streaming) |
| **Ctrl+Shift+Z** | **Cmd+Shift+Z** | Redo (available after OBS stops streaming) |
| **Ctrl+,** | **Cmd+,** | Open or close Settings |
| **Ctrl+Shift+I** | **Cmd+Shift+I** | Report issue (last 60s) |
| **?** or **F1** (hold) | **?** or **F1** (hold) | Show keyboard shortcuts overlay |
| **Meta+Shift+F** (global) | **Cmd+Shift+F** (global) | Toggle monitor following |

## Capture-Edit Panels

| Shortcut | Focus / Scope | Action |
|----------|---------------|--------|
| **J** or **Down** | Segment Explorer (when focused) | Next segment |
| **K** or **Up** | Segment Explorer (when focused) | Previous segment |
| **Left** | Viewport (when focused) | Back 1 frame |
| **Right** | Viewport (when focused) | Forward 1 frame |
| **Shift+Left** | Viewport (when focused) | Back 5 frames |
| **Shift+Right** | Viewport (when focused) | Forward 5 frames |
| **Esc** | Capture-Edit | Exit theater mode if open, or close Take preview and return to live view |

## Export-Prep

| Shortcut | Action |
|----------|--------|
| **E** | Export MP4 |
| **J** or **Down** | Next marker |
| **K** or **Up** | Previous marker |
| **P** | Promote or unpromote focused marker to chapter |
| **Space** | Play or pause assembled preview (when at least one Good Take has footage) |
| **Esc** | Exit theater mode if open, or close assembled preview |

## Experimental Modes (Cull, Review, and Compare)

### Cull

| Shortcut | Action |
|----------|--------|
| **1** / **2** / **3** / **4** | Filter takes: Show all takes / Show active / Show alternatives / Show discarded |
| **S** / **M** / **L** | Tile size: small / medium / large |
| **A** | Set selected take active (when 1 take is selected) |
| **G** | Mark selected takes as Alternative |
| **D** | Discard selected takes |
| **Esc** | Clear selection |

### Review

| Shortcut | Action |
|----------|--------|
| **J** / **K** | Next take / Previous take |
| **A** | Set focused take active |
| **Shift+A** | Mark focused take as Alternative |
| **D** | Discard focused take |
| **\\** | Compare focused take with active take |

### Compare (Overlay inside Review)

| Shortcut | Action |
|----------|--------|
| **A** | Keep A active and close Compare |
| **B** | Keep B active and close Compare |
| **Esc** or **\\** | Close Compare |

## Assignable Commands Without Default Keys

You can bind these commands in **Settings > Hotkeys** (those marked global-eligible can also fire while another app is focused):

- **Capture (global-eligible):** Start capture, Pause capture, Resume capture
- **OBS (global-eligible):** Start, Stop, or Toggle OBS streaming, OBS recording, and OBS virtual camera; Switch OBS to scene 1 through scene 9
- **Automation (global-eligible):** Resume following after manual switch
- **View and Segment Explorer (in-app):** Toggle module names, Collapse all segments, Expand all segments, Open monitor follow settings
- **Take (in-app):** Transcribe selected take, Cancel selected take transcription
