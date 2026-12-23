---
revision: 2026-12-18.1
status: canonical
policy: replace-not-append
---

# RetakeForge first principles

Use these confirmed product tradeoffs with [terminology.md](terminology.md) and [anti-patterns.md](anti-patterns.md).

| ID | Scope | Rule | Exception | Evidence |
| --- | --- | --- | --- | --- |
| P01 | architecture | Keep the DVR and curation core sport-agnostic so creators and teams share one recorder. Use RetakeForge's general view/play UI for post-curation viewing and playback, not a separate sports-specific Review UI. | Domain Packs supply metadata and interchange, such as standard dive codes and external diving-log JSON interchange. | Extensible DVR platform vision (2026-06-18), DVR curation language (2026-12-16), product review (2026-12-18) |
| P02 | architecture, storage | Prefer composable retention, storage placement and capability rules with simple defaults over one hardcoded policy because needs differ by collection and Take. | Let users override the preset; opting out of backup encryption requires an explicit choice and warning. | Review curation and retention workflow (2026-12-16), node storage and security model (2026-12-16) |
| P03 | ux | Prefer a watch-first gallery with playlist playback over a precision timeline because people find moments by watching clips through. | Show `-1f` and `+1f` only inside optional deep inspection, never on live surfaces. | Playback-first scrubbing (2026-02-21), transport redesign (2026-06-13), review curation workflow (2026-12-16) |
| P04 | ux | Prefer watching attempts back-to-back over core side-by-side A/B comparison or ghost overlays because coaches and creators need to review, not align clips for a demo. | Specialist comparisons belong outside core, for example in a Domain Pack. | Review curation and retention workflow (2026-12-16) |
| P05 | ux | Prefer hands-free Live Delay, then temporary Look-Back, then optional Save and Trim over one screen of controls because most replays need no edits. | Return automatically if unsaved; adapt deliberate input to the device, such as D-pad nudges or touch handles. | DVR curation UX foundations (2026-12-16) |
| P06 | architecture, storage | Prefer selective capture and non-destructive edits over forced recording or silent deletion because watching is not keeping and a saved Take must survive by default. | Unkept footage rolls out; destructive policies need opt-in. An offline Save is a queued intent, not success. Reuse its ID, station, session and range on retry; report expiry, never substitute. | Review curation workflow (2026-12-16), networking and multi-node architecture (2026-12-16) |
| P07 | architecture, storage | Prefer on-device HDMI Live Delay, Save and review over cloud dependencies because one box must work without internet or clients. | Backup adapters are optional. Encrypt by default; never fall back to plaintext on failure. | Node storage, backup and security model (2026-12-16; SQLite + BLAKE3 are a research baseline, not a mandate) |
| P08 | network | Prefer HDMI TV, phone controls and clip pulls over live HD on every phone because preview traffic must yield to ingest, Live Delay and Save under load. | For many live previews, give simple hardware recipes and measure venue capacity; do not cap participation by product tier. | Networking scale and multi-node architecture (2026-12-16) |
| P09 | security | Prefer explicit consent and per-action capabilities over job titles or implicit sharing because Save is not Release and a URL or hash grants no permission. | Role templates may seed permissions. AI tags remain uncertain suggestions with provenance, never identity proof or consent. | DVR curation UX foundations (2026-12-16), node storage and security model (2026-12-16) |
| P10 | workflow | Prefer measured, performance-first design and concise visuals people can probe over naive builds and walls of text because assumptions hide bottlenecks and UX mistakes. | Keep re-encoding off capture hot paths; measure derived renditions separately. Add detail on demand. | Performance and verification reviews (2026-05-21, 2026-06-20, 2026-12-16) |

Replace a changed rule in place under its stable ID; never append a running decision log.
Bump the revision and recheck open work against the replacement before integration.
