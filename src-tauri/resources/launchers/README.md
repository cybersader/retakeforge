# RetakeForge Dual Desktop Launchers

RetakeForge ships **RetakeForge** and **RetakeForge Replay** in one shared binary (`retakeforge`) with hard process and window isolation and no in-app cross-navigation between them.

## Profiles and Single-Instance Locks

| Launcher | CLI Flag | Window Title | Single-Instance Lock |
| --- | --- | --- | --- |
| RetakeForge | `--launcher studio` (default, or `--studio`) | `RetakeForge` | `com.retakeforge.studio` |
| RetakeForge Replay | `--launcher replay` (or `--replay`, legacy `RETAKEFORGE_DVR_PILOT=1`) | `RetakeForge Replay` | `com.retakeforge.replay` |

Duplicate launches of the same launcher focus the existing window without interfering with the other launcher.

The creator display name is RetakeForge. Keep the `studio` profile slug, CLI flags, `RETAKEFORGE_LAUNCHER=studio`, lock IDs and `com.retakeforge.app` application identifier unchanged for compatibility with existing shortcuts, IPC clients and app data locations.

## OS Shortcut Packaging

- **Linux (`.desktop`):** Install `com.retakeforge.studio.desktop` and `com.retakeforge.replay.desktop` into `~/.local/share/applications/` (user) or `/usr/share/applications/` (system). Name the first one `RetakeForge.desktop` there: the window sends the name of its menu entry, and on Wayland the desktop only finds the icon if the file has exactly that name. The .deb and .rpm install both files under the right names.
- **Windows:** The NSIS installer (`src-tauri/windows/hooks.nsh`) installs both `RetakeForge` (`com.retakeforge.app`) and `RetakeForge Replay` (`--launcher replay`, `com.retakeforge.replay`) in the Start menu, and on the desktop when desktop shortcuts are enabled. Both shortcuts are preserved during updates, added when installing over an older version, and removed on uninstall. Each running profile calls `SetCurrentProcessExplicitAppUserModelID` so Windows keeps them separate in the taskbar.
- **macOS:** The `.dmg` installs `RetakeForge.app`. In the recording app's top menu bar, **File > Open RetakeForge Replay** launches a separate Replay process via `open -n -a <RetakeForge.app> --args --launcher replay` with its own window and single-instance lock (`com.retakeforge.replay`). Replay has no menu item back to the recording app. Scripts can also run the bundled `retakeforge` executable with `--launcher studio` or `--launcher replay`.

Room TV isolation (`RETAKEFORGE_DVR_REQUIRE_MIRROR=1` and verified display binding) remains enforced identically when booting via `--launcher replay`.
