---
title: OBS Settings Reference
description: Recommended OBS encoder settings by encoder type, keyframe warnings, port fallback, and mixed-settings behavior.
---

For step-by-step stream target setup, Replay format rules, and optional WebSocket control, see [OBS Setup](../getting-started/obs-setup.md).

## Recommended Encoder Settings

Open **Settings > Output** in OBS Studio, set **Output Mode** to **Advanced**, and open the **Streaming** tab.

| Setting | Value | Effect |
|---------|-------|--------|
| Keyframe Interval | **1 second** | Cuts, retries, and pauses land within about 1 second, and the live preview stays about 2 to 3 seconds behind OBS |
| B-Frames | **0** | Clean cuts at GOP boundaries without missing forward references |
| Output Mode | **Advanced** | Exposes the Keyframe Interval and B-frames fields |

## By Encoder

### NVENC (NVIDIA)

| Setting | Value |
|---------|-------|
| Keyframe Interval | `1` |
| Max B-frames | `0` |
| Look-ahead | Unchecked |

### x264 (CPU)

| Setting | Value |
|---------|-------|
| Keyframe Interval | `1` |
| x264 Options | `bframes=0` |

Alternatively, set **Tune** to `zerolatency`, which disables B-frames and enables low-latency encoding.

### AMD AMF

| Setting | Value |
|---------|-------|
| Keyframe Interval | `1` |
| Max B-frames | `0` (when available in your driver version) |

## What Happens Without These Settings

### Longer keyframe interval (for example, 2 seconds or Auto)

Cuts, retries, and pauses wait for the next keyframe. A 2-second interval means up to 2 seconds between cut points. OBS's default "Auto" setting (0) often produces keyframes about every 8.3 seconds at 30 fps, which delays every retry or new Take by several seconds. After Rewind, the new part begins with the next keyframe too.

The live preview in **Capture** also plays completed groups of pictures and runs about one keyframe interval plus a second behind OBS. Increasing the keyframe interval adds that extra time directly to the preview delay.

While OBS is streaming, RetakeForge measures each completed GOP. If a completed GOP exceeds **2.5 seconds**, a warning banner appears at the top of the window explaining how to set Keyframe Interval to 1 and B-frames to 0 in OBS. The banner clears automatically after three consecutive short GOPs arrive.

### B-frames enabled

B-frames reference future frames. When RetakeForge cuts at a GOP boundary without re-encoding, trailing B-frames can lose their forward reference and produce visual glitches at edit points in the exported video.

### Mixing different OBS settings in one project

If you stop OBS, change video or audio encoder settings (such as resolution or sample rate), and record more Takes in the same project, each Take plays back inside RetakeForge with its own settings. When you export those Takes together, RetakeForge warns you that parts of the video may not play and asks you to check the file before sharing it.

## Connection Details and Port Fallback

To check your local RTMP server address, stream key, or optional WebSocket status inside the app, click the **OBS** button at the top right of the app bar.

- RetakeForge binds `127.0.0.1:1935` by default.
- If port `1935` is busy, RetakeForge tries ports `1936` through `1940` and displays a banner naming the active port.
- If OBS is streaming to RetakeForge while WebSocket is connected but no video reaches RetakeForge (for example after restarting RetakeForge), a banner advises you to stop and start streaming again in OBS.
