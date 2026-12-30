# RetakeForge Roadmap

RetakeForge combines a non-destructive creator recorder for OBS Studio with an extensible, sport-agnostic local DVR and live curation platform (**RetakeForge Replay**). Both desktop launchers share one recorder engine and run locally without requiring an account or an internet connection.

For canonical product rules and vocabulary, see [knowledge-base/03-reference/first-principles.md](knowledge-base/03-reference/first-principles.md) and [knowledge-base/03-reference/terminology.md](knowledge-base/03-reference/terminology.md).

## Shipped in Alpha (Working Today)

### Core Capture and Creator Workspace (RetakeForge)
- Local RTMP ingest from OBS Studio (`rml_rtmp`) into a bounded GOP ring buffer and durable project spool.
- Keyframe-aligned rewind (leaves out the last seconds and keeps the part before), pause/resume, Segment and Take organization, and extensible marker taxonomy.
- Non-destructive codec-copy export to MP4 with chapter metadata (no re-encoding on the capture or export path).
- SolidJS workspace (**The Forge**) with four workflow modes, four-tier playback cache, and rebindable in-app and global keyboard shortcuts.
- Optional OBS WebSocket v5 control and status integration (separate from RTMP media ingest).

### Local Delayed Playback (RetakeForge Replay)
- Separate desktop launcher (`--launcher replay`) with hard process and window isolation from Creator Mode.
- Hands-free Live Delay (any delay from 4 to 45 seconds by waiting, plus Same as before), temporary Look-Back (`-10s`, slow motion, clip selection strip), Undo of recent presses, TV remote navigation, and explicit local Save on Linux, Windows, and macOS (unkept footage rolls out; watching never saves; physical Windows and macOS testing pending).
- Private Review gallery on Linux, Windows, and macOS with back-to-back playback and non-destructive GOP-aligned trim (explicit two-step local export currently works on Linux only; physical Windows and macOS testing pending).
- Direct Camera capture paths for Linux V4L2, Windows DirectShow, and macOS AVFoundation at 30 fps and 29.97 fps NTSC (Linux is the primary pilot target, with an experimental switch for older interlaced cameras on Linux and Windows; Windows and macOS physical hardware qualification is pending, and Direct Capture currently records video with silent synthetic audio rather than microphone audio).
- Local Wi-Fi Phone Remote web app in Replay (paired privately via QR or code for playback controls and Save confirmations without streaming video to the phone; real venue multi-device field testing pending).
- Optional Diving Forge Domain Pack on Linux for specialist metadata and JSON/CSV note export, keeping the DVR core sport-agnostic.

### Distribution and Optional Remote Sharing
- Cross-platform alpha builds for Linux (`.rpm`, `.deb`, `.AppImage`), Windows (`.exe`), and macOS Apple Silicon (`.dmg`).
- Opt-in Minisign-verified updater supporting GitHub Releases, local venue mirrors, and offline USB bundles (disabled by default; OS code signing pending).
- Opt-in end-to-end encrypted Remote Clip Sharing (defaults to Local only; requires explicit two-step consent per release; direct peer transfer via `remote-share-iroh` stays opt-in and excluded from default installers).

## Current Phase (In Progress)

### Replay Physical Hardware Qualification
- Measure wired HDMI optical delay across the 4 to 45 second range by filming a witness clock and room TV across Linux, Windows, and macOS.
- Qualify Windows and macOS clip saving, cameras, hardware H.264 encoders, and display-privacy mirror checks on physical machines.
- Verify physical remote controls (USB HID, IR via Flirc, foot pedals, and opt-in unfocused media/F13 to F16 keys) on dual-screen setups.

### Remote Clip Sharing Qualification
- Qualify real two-machine pairing, encrypted mailbox delivery, revocation during upload, and opt-in direct peer transfer across real venue networks.

### Creator Playback and Workflow Polish
- Finish desktop qualification of playback transport refinements, marker taxonomy scoping, and local transcript-assisted navigation.

## Planned (Near Horizon)

- **Exporting saved clips and Domain Packs on Windows and macOS:** Replay already saves, plays, and trims clips in Private Review on Linux, Windows, and macOS (automated tests cover Windows and macOS; physical testing is pending), while exporting a copy of a saved clip and Domain Packs currently work on Linux only.
- **OS code signing:** Windows Authenticode and Apple Developer ID signing/notarization to remove first-launch warnings.
- **Intel macOS support:** Evaluate universal or `x86_64` macOS installer targets if needed.
- **Export fidelity:** Improved marker-to-export alignment options and standard editor interchange formats while keeping codec copy as the default.
- **Local control API and Creator Mode companion web controls:** Add a general local control API and a companion marker panel for Creator Mode alongside Replay's existing local Phone Remote, while never interrupting local ingest or HDMI Live Delay.

## Long-Term Vision

Keep the local recording, delay, and curation core sport-agnostic and offline-first (one computer, camera, and wired HDMI display must work with zero internet or cloud accounts). Domain Packs supply specialist fields, views, and file interchange adapters on top of the shared core without forking the recorder.
