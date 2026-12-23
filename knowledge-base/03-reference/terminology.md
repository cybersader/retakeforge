# RetakeForge terminology

Canonical shared vocabulary. Use *selective capture*, not *ephemeral by default*: unkept footage rolls out of the buffer; watching a replay does not save it.

## RetakeForge core

- **Stream:** The continuous incoming feed. Watching an earlier moment does not stop ingest.
- **Project:** The saved creator recording, including its organization, settings and export choices. A session is the open project's runtime state.
- **Segment:** An ordered group of Takes, such as an introduction or a set of attempts. It is not a video encoding unit.
- **Take:** A recorded time range plus metadata, not a separate copy of the video. In DVR curation, a proposed range becomes a kept Take only on Save.
- **Tag:** A label for finding or grouping Segments and Takes. A structured field can carry a value such as a score.
- **EDL (Edit Decision List):** The non-destructive list of ranges and trims that defines the cut. Distinguish this internal list from an exported skip list or editor interchange file.
- **GOP (Group of Pictures):** A keyframe and the frames that follow it until the next group. Codec-copy cuts use GOP boundaries.
- **Spool:** On-disk storage of encoded GOPs for the creator project. It is not the rolling RAM buffer, a playback cache or a backup.

### Marker

A typed point in time, such as entry into the water. A Take marker measures time from the Take's start. It marks an instant, not the whole attempt or necessarily a keyframe.

### Marker Behaviors (Primitives)

A marker type can annotate only or bind one action, such as starting a new Take or promoting a chapter.

### Take States

**Good** (`active` in stored data) ships in the cut. Multiple Good Takes in one Segment ship in sequence. **Alternative** is a kept backup, **Discarded** a rejected Take. **Recording** means growing now, not a keep-status.

### Modes

Creator workflow surfaces: **Capture-Edit**, **Cull**, **Review** and **Export-Prep**. These are not recording states or a prescription for DVR screens.

## DVR and curation extensions

- **Live Delay:** Hands-free playback at a chosen offset behind the moving Stream. Returning here rejoins that moving point, not the undelayed feed.
- **Look-Back:** A temporary replay. Without a Save it returns automatically to Live Delay.
- **Watcher:** Optional compute that suggests action boundaries or metadata. Preserve the source and uncertainty of a guess separately from human confirmation.
- **Router:** Rules that combine user choices, device context and suggestions to choose destinations and trigger actions. Routing does not grant access.
- **Capability:** Permission for a person or device to perform one action. Saving, releasing to a recipient, downloading and controlling the shared TV are distinct.
- **Domain Pack:** An extension supplying specialist fields, views and integrations, such as dive codes and dive-list progression. The recorder stays sport-agnostic.
- **Delivery Tier:** What a client receives given current capacity, such as controls only, clip pulls, filmstrips or live previews. Not a subscription or permission level.
- **Recovery Kit:** Restore instructions, backup location and recovery code kept separately from the recording node and backup. It is not the backup or access to its destination.

See [first-principles.md](first-principles.md) for current product tradeoffs and [anti-patterns.md](anti-patterns.md) for common mistakes to avoid.
