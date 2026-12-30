---
title: OBS Setup
description: Configure OBS Studio to send video to RetakeForge with clean keyframe cuts.
---

RetakeForge receives video from OBS Studio through a local RTMP stream on `127.0.0.1`. This page covers the stream target, recommended encoder settings, Replay format requirements, and optional OBS remote controls.

## Stream Target

1. Open OBS Studio.
2. Go to **Settings > Stream**.
3. Set **Service** to **Custom...**.
4. Set **Server** to `rtmp://localhost:1935/live`.
5. Set **Stream Key** to any non-empty value, such as `retake`.
6. Click **OK**.

If port `1935` is already in use on your computer, RetakeForge automatically listens on the next free port from `1936` through `1940`. The welcome screen, a banner at the top of the project window, and the **OBS** menu at the top right all show the port that is actually open. Change the port number in OBS to match, or use **Point OBS here & start streaming** in the **OBS** menu once WebSocket control is connected.

In OBS, **Start Streaming** sends video to RetakeForge without saving a Take. To save Takes into your project, click **Start Recording** in RetakeForge after the live picture arrives. See [First Recording](./first-recording.md).

## Encoder Settings

Go to **Settings > Output**, set **Output Mode** to **Advanced**, and open the **Streaming** tab.

:::caution
Keep a 1-second keyframe interval and disable B-frames. Longer intervals delay cuts and live preview, and B-frames can cause visual glitches where exported Takes join.
:::

### NVENC (NVIDIA GPU)

| Setting | Value | Why |
|---------|-------|-----|
| Keyframe Interval | **1** second | Cuts, retries, and pauses land within about 1 second, and the live preview stays closer to OBS |
| Max B-frames | **0** | Avoids frames that reference future frames across cut boundaries |
| Look-ahead | **Unchecked** | Not needed when B-frames are set to 0 |

### x264 (CPU)

| Setting | Value | Why |
|---------|-------|-----|
| Keyframe Interval | **1** second | Cuts, retries, and pauses land within about 1 second, and the live preview stays closer to OBS |
| x264 Options | `bframes=0` | Disables B-frames |

Alternatively, set **Tune** to `zerolatency`, which also disables B-frames.

### Why These Settings Matter

RetakeForge exports video using codec copy without re-encoding. Because cuts can only happen at keyframe boundaries, the keyframe interval sets the smallest step for retries, pauses, and Take boundaries. The live preview in Capture also plays completed groups of pictures and runs about one keyframe interval plus a second behind OBS (about 2 to 3 seconds behind with a 1-second interval, and longer if keyframes are farther apart).

Keep the same OBS resolution, frame rate, and audio settings across all Takes in one project. If you change OBS settings between Takes, each Take plays back with its own settings inside RetakeForge, and export warns that parts of the combined video may not play so you can check the file before sharing it.

See [OBS Settings Reference](../reference/obs-settings.md) for AMD AMF settings, what happens when settings are missed, and [GOP Buffer](../architecture/gop-buffer.md) for how the buffer works.

## Replay Live Delay

RetakeForge Replay plays the OBS stream as it arrives without re-encoding it. Live Delay accepts only these settings:

| Setting | Required | Refused |
|---------|----------|---------|
| Frame rate (**Settings > Video**) | **30** or **29.97** fps | 60 fps |
| Keyframe interval | **1** second | 2 seconds |
| B-frames | **0** | Any |
| Sample rate (**Settings > Audio**) | **48 kHz** | 44.1 kHz |
| Channels (**Settings > Audio**) | **Stereo** | Mono |

If Replay shows "Live Delay cannot use this video format", stop the stream, correct these settings, and start the stream again. If Replay asks for a restart, restart it too.

## WebSocket Control (Optional)

You can record and export without connecting OBS WebSocket. Connecting WebSocket lets you start or stop OBS streaming and recording, toggle the virtual camera, or switch scenes from inside RetakeForge:

1. In OBS, open **Tools > WebSocket Server Settings**. Enable the WebSocket server and leave authentication turned on. The default port is `4455`.
2. Click **Show Connect Info** and copy the server password. Close the connection info window and click **OK** in **WebSocket Server Settings** to apply the change.
3. In a RetakeForge project, click the **OBS** button at the top right (it shows **OBS** with **password needed**). Expand the **OBS** status row, paste the password into **WebSocket password (blank if none)**, and wait for **OBS connected**.
