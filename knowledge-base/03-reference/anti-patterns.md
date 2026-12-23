# RetakeForge anti-patterns

Before building, check the proposed interaction against [first-principles.md](first-principles.md) and use [terminology.md](terminology.md) for shared names.

| Mistake | Do this instead | Principle |
| --- | --- | --- |
| Show `-1f` / `+1f` on Live Delay or Quick-Save. | Let people watch. Reveal frame stepping only when they open deep inspection. | [P03](first-principles.md) |
| Add A/B Compare or ghost overlays to core. | Play attempts back-to-back in the current group. Let people return to a clip to add a note. | [P04](first-principles.md) |
| Bake boards, dives or degree of difficulty into every recorder. | Keep Streams, Takes and Tags universal. Put dive codes and interchange in the Diving Pack. | [P01](first-principles.md) |
| Build a separate sports-specific Review UI or code an opinionated layout before agreeing on mockups. | Use RetakeForge's general view/play UI for post-curation viewing and playback. Agree on design direction before building production UI. | [P01](first-principles.md), [P10](first-principles.md) |
| Put live playback, review, setup and admin on one page. | Start with Live Delay. Reveal Look-Back, Save and Trim as needed. Keep library and setup tasks separate. | [P05](first-principles.md) |
| Hardcode Coach/Athlete powers or one global retention policy. | Offer editable capability templates and a non-destructive preset with composable retention and placement rules. | [P02](first-principles.md), [P09](first-principles.md) |
| Treat a replay as a permanent recording or a queued Save as completed. | Let unkept footage roll out. Reuse the Save ID on retries and show Saved only after durable retention. | [P06](first-principles.md) |
| Require a cloud account or a connected phone to watch practice. | Verify HDMI Live Delay and local Save with neither internet nor clients. | [P07](first-principles.md) |
| Assume native `iroh` or BLE carries live video to mobile browsers. | Keep BLE for small controls. Test browser media separately; shed previews before disrupting ingest or Save. | [P08](first-principles.md) |
| Treat a URL or BLAKE3 hash as permission, or an AI guess as fact. | Check access per action. Keep the suggestion's source and uncertainty separate from human confirmation and Release. | [P09](first-principles.md) |
| Present a wall of text inside an architecture diagram. | Show one decision or flow that reads in three seconds. Let people probe for evidence and measurements. | [P10](first-principles.md) |
