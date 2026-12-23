---
title: Stream from Your Phone
description: Use your phone as a camera in OBS and stream to RetakeForge on the same computer.
---

If your phone works as a webcam, you can use it as a camera in OBS. Run OBS and RetakeForge on the same computer. RetakeForge listens on `127.0.0.1`, so a phone on the same Wi-Fi network cannot stream directly to it.

## How It Works

```
Phone camera → OBS on your desktop → Local RTMP stream → RetakeForge
```

OBS encodes the video and audio as H.264 and AAC. You can add markers, review Takes and export your recording as you would with any other OBS source.

## Setup

### 1. Connect Your Phone

Enable webcam mode on your phone if it supports one, or use a compatible webcam app. Follow the instructions for your device to connect over USB or Wi-Fi.

### 2. Add the Camera in OBS

In **Sources**, select **+** and add a **Video Capture Device**. Choose your phone or its webcam app from the device list. Check the picture in the OBS preview before you start streaming.

If you already use an RTMP broadcaster such as Larix Broadcaster, you need a separate receiver that can feed the video into OBS. Use the receiver's address and stream key in the phone app.

### 3. Configure the OBS Stream

Follow [OBS Setup](../getting-started/obs-setup.md) to send the stream to RetakeForge. The default server URL in OBS is `rtmp://localhost:1935/live`.

### 4. Encoder Settings (Recommended)

Use these settings in OBS:

| Setting | Value | Why |
|---------|-------|-----|
| Resolution | 1080p (1920x1080) | Good quality, manageable bandwidth |
| Frame Rate | 30 fps | Reduces encoding work compared with 60 fps |
| Bitrate | 4-8 Mbps | Higher bitrates preserve more detail but use more storage. |
| Keyframe Interval | 1 second | Rewind snaps to a keyframe. |
| B-frames | 0 | This avoids references to future frames across cuts. |
| Codec | H.264 | RetakeForge requires H.264 video. |
| Audio | AAC, 48kHz | Standard |

### 5. Start Streaming

1. Start RetakeForge on your desktop.
2. Check that the port in OBS matches the port RetakeForge reports.
3. In OBS, select **Start Streaming**.
4. Check that the RetakeForge viewport shows your phone's camera feed.

## Tips

- **Wi-Fi:** If you connect wirelessly, keep your phone and computer on the same local network. Wi-Fi 5 or 6 can help reduce delays and dropped frames.
- **Battery life:** Plug in your phone for longer recordings.
- **Camera placement:** Use a tripod or phone mount to keep the picture steady.

## Limitations

- **Single stream:** RetakeForge accepts one RTMP stream at a time. Combine your sources in OBS before streaming.
- **Markers:** Add markers from the desktop while you record.
- **Connection loss:** If your phone disconnects, OBS may keep streaming without the camera feed. Check the preview before you continue.

## Alternatives: Already-Filmed Footage

If you've already recorded on your phone and want to bring it into RetakeForge:

| Method | How |
|--------|-----|
| **AirDrop / Quick Share** | Send to desktop, then File → Import in RetakeForge |
| **USB cable** | Connect phone, copy files, then import |
| **Shared folder (SMB/NFS)** | Set up network share, import from there |
| **Cloud sync (iCloud, Google Drive)** | Sync to desktop folder, import |
| **Syncthing** | Open-source peer-to-peer sync, auto-imports when file arrives |

File import is planned; see the [Roadmap](../roadmap.mdx) (coming soon).

## Future: Multi-Input Streaming

RetakeForge's roadmap includes multi-input support: streaming from multiple sources simultaneously (phone + OBS, multiple cameras, hardware encoders). Each source would get its own stream key and buffer. See the [Roadmap](../roadmap.mdx) for status.

## Future: PWA Companion

A phone-based web app that shows your marker buttons as a touch grid. Tap markers on your phone while recording on your desktop. Status: planned (see [Roadmap](../roadmap.mdx)).
