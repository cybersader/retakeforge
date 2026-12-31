---
title: Keyboard Shortcuts
description: How in-app and global keyboard shortcuts work in RetakeForge, and how to rebind them.
---

RetakeForge lets you drive capture, review, and export from the keyboard. You can view active in-app bindings at any time by holding **?** or **F1**, and rebind in-app or global shortcuts in **Settings > Hotkeys** (**Ctrl+,** on Windows or Linux, **Cmd+,** on macOS).

## Capture Shortcuts (In-App and Global Defaults)

On macOS, global shortcuts that use **Ctrl** in the table below use **Cmd** instead (for example, **Cmd+Shift+T** for Retry).

| Shortcut | Action |
|----------|--------|
| **N** | New segment |
| **T** | New take in current segment |
| **R** or **Ctrl+Shift+T** (global) | Retry (start fresh take, keeping the previous take as Alternative) |
| **Shift+R** or **Ctrl+Shift+R** (global) | Rewind: leave out the last seconds and go on recording |
| **Space** or **Ctrl+Shift+P** (global) | Pause or resume capture (local Space toggles preview playback when previewing a Take in Capture or the assembled cut in Export-Prep) |
| **M** or **Ctrl+Shift+M** (global) | Drop marker on the opened or recording take |
| **C** | Drop chapter marker on the opened or recording take |
| **G** | Mark the opened or recording take as Good |
| **X** | Discard the opened or recording take (while recording, continues in a new take) |
| **L** | Label moment (currently unavailable: "Labels are not available yet.") |

## How Shortcut Scope Works

- **Capture-only local keys:** **N**, **T**, **R**, **Shift+R**, **G**, **X**, **M**, **C**, and **L** fire locally only while **Capture** is visible, so pressing them in **Cull**, **Review**, or **Export-Prep** will not alter a hidden recording.
- **Global (OS-level) shortcuts:** Default global shortcuts (**Ctrl/Cmd+Shift+T**, **Ctrl/Cmd+Shift+R**, **Ctrl/Cmd+Shift+P**, **Ctrl/Cmd+Shift+M**, and **Meta+Shift+F** / **Cmd+Shift+F** for Monitor Follow) fire even while another app such as OBS has focus, or while another page is open inside RetakeForge. While you are typing in a text field or have a modal overlay open inside RetakeForge, shortcuts stay paused so your typing is never interrupted.
- **Spacebar while previewing:** By default, pressing **Space** inside RetakeForge plays or pauses an opened Take in **Capture** or the assembled preview in **Export-Prep**, while the global **Ctrl/Cmd+Shift+P** shortcut always pauses or resumes capture. You can change this behavior in **Settings > Appearance > Spacebar while previewing a take**.
- **Undo and Redo:** **Ctrl/Cmd+Z** and **Ctrl/Cmd+Shift+Z** work while recording is paused, or after streaming in OBS has stopped. Pressing them while actively recording displays `Undo and Redo work while recording is paused, or after you stop streaming in OBS.`
- **Panel-focused keys:** In **Capture**, clicking the **SEGMENTS** list focuses **Segment Explorer** (**J**/**K** or **Down**/**Up**), while clicking the video area focuses **Viewport** (**Left**/**Right** and **Shift+Left**/**Shift+Right** to step frames).
- **Linux Wayland global shortcuts:** On Wayland, your desktop manages global shortcuts through the XDG GlobalShortcuts portal. The first time you add a global key, your desktop asks you to approve it, and later changes happen in your desktop's shortcut settings.

:::tip
Hold **?** or **F1** to view the live shortcut overlay for the current screen, then release the key to close it. If you opened it from the **Help** menu, press **Esc** or click outside it.
:::

See the [Hotkey Reference](../reference/hotkeys.md) for the complete tables covering Navigation, Export-Prep, experimental Cull, Review, and Compare modes, Automation, and unbound commands you can assign in **Settings > Hotkeys**.
