---
title: Stream from Your Phone
description: Use your phone as a camera in OBS and send the stream to RetakeForge on the same computer.
---

If your phone works as a webcam, you can add it as a camera source in OBS Studio and stream from OBS into RetakeForge on the same computer. RetakeForge listens only on `127.0.0.1` (localhost), so a phone on Wi-Fi cannot stream directly to RetakeForge without a receiver on your computer.

## How It Works

```text
Phone camera -> OBS on your computer -> Local RTMP stream -> RetakeForge
```

OBS encodes the video and audio as H.264 and AAC. Once video reaches RetakeForge, you record Takes, mark moments, and export exactly as you would with any other OBS source.

## Setup

### 1. Connect Your Phone

Turn on webcam mode on your phone if your phone supports it, or install a compatible webcam app. Follow the instructions for your device to connect over USB or local Wi-Fi.

### 2. Add the Camera in OBS

In OBS **Sources**, click **+** and add a **Video Capture Device**. Choose your phone or webcam app from the device list and confirm the picture looks right in the OBS preview.

If you use a phone RTMP broadcaster such as Larix Broadcaster, run a local RTMP receiver on your computer to feed the video into OBS, and enter that receiver's address in the phone app.

### 3. Configure OBS Stream and Encoder Settings

Follow [OBS Setup](../getting-started/obs-setup.md) to set the OBS stream target (`rtmp://localhost:1935/live`, stream key `retake`) and recommended encoder settings (**Keyframe Interval** `1` second, **B-frames** `0`, H.264 video, 48 kHz AAC audio). For 1080p at 30 fps, a bitrate of 4 to 8 Mbps balances detail and disk usage.

### 4. Start Streaming and Recording

1. Open RetakeForge and create or open a project.
2. Check that the port in OBS matches the port RetakeForge shows (default `1935`, or the fallback port shown in the top banner if `1935` was busy).
3. In OBS, click **Start Streaming**.
4. Wait for your phone camera picture and the **Start Recording** button to appear in RetakeForge, then click **Start Recording** so RetakeForge begins saving Takes.

## Tips

- **Wi-Fi:** Keep your phone and computer on the same local Wi-Fi network (Wi-Fi 5 or 6 helps reduce dropped frames), or use USB for lower latency and steadier bandwidth.
- **Battery life:** Plug in your phone for longer sessions.
- **Camera placement:** Use a tripod or phone mount to keep framing steady.

## Limitations

- **Single stream:** RetakeForge accepts one RTMP stream at a time. Combine multiple cameras or scenes in OBS before streaming.
- **Controls:** Add markers, retakes, and notes from the desktop while you record.
- **Connection loss:** If your phone disconnects from your webcam app, OBS may keep streaming a frozen or blank frame. Check the preview before continuing.
- **Not yet tested:** Phone webcam and phone RTMP setups have not been tested with this version of RetakeForge.

## Already-Filmed Footage and Planned Features

RetakeForge does not currently have a file import menu for bringing already-recorded phone videos into a Creator project. Direct file import, multi-input RTMP streaming, and a phone marker companion for Creator Mode are planned on the [Roadmap](../roadmap.mdx).
