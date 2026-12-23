---
title: Common Workflows
description: How creators use RetakeForge across different recording scenarios.
sidebar:
  order: 0
---

RetakeForge adapts to how you actually create content. Here are the most common workflows.

## Desk Recording (OBS → RetakeForge)

The core workflow. OBS captures your screen/camera, RetakeForge receives the stream.

1. Set up OBS to stream to `rtmp://localhost:1935/live` ([OBS Setup](../getting-started/obs-setup.md))
2. Start RetakeForge, start streaming in OBS
3. Add markers as you record and retake any passages you want to redo.
4. Export when done ([Export Workflow](./export-workflow.md))

**Best for:** Tutorials, screencasts, talking-head videos, podcasts, presentations.

## Phone + Desktop (Multi-Device)

Record B-roll or on-location footage on your phone, bring it into RetakeForge.

**Option A: Live stream from phone**
- If your phone works as a webcam, select it as a camera source in OBS on your desktop.
- Use markers, record retakes and choose which Takes to keep just as you would with any other OBS source.
- [Full phone streaming guide](./phone-streaming.md)

**Option B: Import after filming**
- Record on your phone's native camera app
- Transfer to desktop (AirDrop, USB, cloud sync, shared folder)
- Import into RetakeForge as a new segment (File → Import, coming soon)

**Best for:** Mixed desk + location content, product demos, vlogs with B-roll.

## Quick Publish (One-and-Done)

Skip curation entirely. Record → export → done.

1. Start recording via OBS
2. Use retakes to fix mistakes in real-time (no post-production)
3. When satisfied, hit Quick Export
4. Upload the clean file directly

**Best for:** Social media content, quick updates, "get it right, skip the edit."

## Multi-Machine Transfer

Start a project on one machine, continue on another.

1. Record and curate on Machine A
2. Export as project bundle (`.retakeforge-project`, planned)
3. Open the bundle on Machine B to restore your Segments, markers and settings.
4. Continue editing or export final

**Best for:** Laptop → desktop workflows, shared editing stations.

## Multi-Camera (Future)

Stream from multiple sources simultaneously into RetakeForge.

- Multiple OBS instances on different machines
- Multiple phones via RTMP
- Hardware encoders and RTMP cameras
- Each source gets its own stream key and buffer

See the [Roadmap](../roadmap.mdx) for the architecture plan and status. This is on the roadmap but not yet implemented.

## What's Coming

| Feature | Status | Impact |
|---------|--------|--------|
| File Import (drag-and-drop) | Planned | Phone footage, camera files into workspace |
| Watch Folder | Planned | Auto-import from a monitored folder |
| Project Bundles | Planned | Cross-machine session transfer |
| PWA Companion | Roadmap | Phone as marker controller |
| Multi-Input RTMP | Roadmap | Multiple simultaneous camera sources |
