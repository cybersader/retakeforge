# Tauri + Rust Development Skill

## Purpose

This skill provides patterns and guidance for developing RetakeForge, a Tauri + Rust desktop application.

## When to Use

- Setting up new Tauri/Rust components
- Debugging Rust code
- Working with FFmpeg bindings
- Managing async operations
- Cross-platform considerations

## Project Structure

```
retakeforge/
├── src-tauri/           # Rust backend
│   ├── Cargo.toml       # Rust dependencies
│   ├── src/
│   │   ├── main.rs      # Tauri entry point
│   │   ├── lib.rs       # Core library
│   │   ├── buffer/      # Ring buffer implementation
│   │   ├── obs_control.rs # OBS WebSocket v5 control
│   │   ├── obs_session/ # OBS session management
│   │   ├── video/       # H.264 parsing, fMP4 muxing
│   │   └── commands.rs  # Tauri IPC commands
│   └── tauri.conf.json  # Tauri configuration
├── src/                 # Frontend (SolidJS + TypeScript)
│   ├── index.tsx
│   └── components/
├── package.json
└── vite.config.ts
```

## Development Workflow

### Check Before Coding
```bash
cargo check              # Fast type checking
cargo clippy             # Lints and suggestions
```

### Build Cycle
```bash
cargo build              # Debug build
cargo test               # Run tests
npm start                # Full app with frontend HMR
```

`npm start` and `npm run tauri:dev` use `tauri dev --no-watch`. Frontend HMR remains active through Vite. After Rust, Cargo, or Tauri configuration changes, let any active compile finish, stop the foreground run, and manually restart once. Never use bare watcher-enabled `tauri dev` in this repository; on Linux it can orphan active compiler and linker descendants.

### Common Issues

#### FFmpeg
- Default MP4 export, thumbnails, and Replay Direct Capture invoke the `ffmpeg` CLI on `PATH`: check with `ffmpeg -version`.
- The optional Linux `media-libav` development feature links against pinned FFmpeg shared libraries via `scripts/with-media-libav.sh`.

#### OBS WebSocket
- OBS 28+ has WebSocket built-in
- Enable: Tools > WebSocket Server Settings
- Default port: 4455

#### Async/Await
- Use `tokio` runtime for async
- Tauri commands can be async: `#[tauri::command] async fn ...`
- Avoid blocking the main thread

## Code Patterns

### Tauri Command
```rust
#[tauri::command]
async fn rewind(seconds: u32, state: State<'_, AppState>) -> Result<(), String> {
    let buffer = state.buffer.lock().await;
    buffer.rewind(seconds).map_err(|e| e.to_string())
}
```

### Error Handling
```rust
// Prefer Result over panic
fn parse_frame(data: &[u8]) -> Result<Frame, VideoError> {
    // ...
}

// Custom error types
#[derive(Debug, thiserror::Error)]
enum VideoError {
    #[error("Invalid NAL unit")]
    InvalidNal,
    #[error("Buffer overflow")]
    BufferOverflow,
}
```

### Ring Buffer Pattern
```rust
use std::collections::VecDeque;

struct GopBuffer {
    inner: VecDeque<Gop>,
    max_gops: usize,
}

impl GopBuffer {
    fn push(&mut self, gop: Gop) {
        if self.inner.len() >= self.max_gops {
            let _ = self.inner.pop_front(); // Discard oldest
        }
        self.inner.push_back(gop);
    }
}
```

## Testing Strategy

### Unit Tests
- Buffer operations: push, pop, rewind, boundary conditions
- Keyframe detection: various NAL unit types
- Timestamp calculations

### Integration Tests
- End-to-end: mock OBS -> buffer -> output file
- Verify file playback (ffprobe)

### Manual Testing
- Real OBS connection
- Various recording durations
- Multiple rewind scenarios

## Performance Considerations

### Memory
- Ring buffer is bounded (won't grow unbounded)
- GOP storage: ~60 MB/minute at 1080p/8Mbps
- Monitor with: `cargo build --release && /usr/bin/time -v ./target/release/retakeforge`

### CPU
- Avoid re-encoding (remux only)
- Lock-free data structures where possible
- Profile with: `cargo flamegraph`

### Latency
- OBS WebSocket: ~10-50ms latency
- Rewind operation: < 100ms target
- File finalization: proportional to size

## Cross-Platform Notes

### Windows
- FFmpeg: `winget install ffmpeg` (CLI on `PATH`)
- Paths: Use `std::path::PathBuf`
- Line endings: Rust handles automatically

### macOS
- FFmpeg: `brew install ffmpeg`
- Code signing required for distribution
- Notarization for Gatekeeper

### Linux
- FFmpeg: `apt install ffmpeg` or `dnf install ffmpeg` (CLI on `PATH`)
- AppImage and `.deb` for distribution (install `patchelf` for AppImage bundling)
- Test on both X11 and Wayland

## Quick Reference

### Cargo Commands
```bash
cargo check              # Type check
cargo build              # Debug build
cargo build --release    # Release build
cargo test               # Run tests
cargo test -- --nocapture  # Tests with output
cargo clippy             # Lints
cargo fmt                # Format code
cargo doc --open         # Generate docs
```

### Tauri Commands
```bash
npm start                # Safe development mode
npm run tauri:dev        # Same no-watch development path
npm run tauri:build      # Production build
```

### FFprobe (verify output)
```bash
ffprobe -show_streams output.mp4
ffprobe -show_frames -select_streams v output.mp4 | head -50
```

## See Also

- `docs-site/src/content/docs/architecture/overview.md` - System architecture overview
- `ROADMAP.md` - Development roadmap
- `docs-site/src/content/docs/architecture/gop-buffer.md` - Video and GOP fundamentals
- `docs-site/src/content/docs/reference/obs-settings.md` - OBS integration settings
