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
- **Windows:** Package two Start Menu or Desktop shortcuts pointing at `retakeforge.exe` with arguments `--launcher studio` (`RetakeForge`) and `--launcher replay` (`RetakeForge Replay`).
- **macOS:** Launch the bundled `retakeforge` executable with `--launcher studio` or `--launcher replay`.

Room TV isolation (`RETAKEFORGE_DVR_REQUIRE_MIRROR=1` and verified display binding) remains enforced identically when booting via `--launcher replay`.
