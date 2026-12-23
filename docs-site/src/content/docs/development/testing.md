---
title: Testing Strategy
description: Testing approaches in RetakeForge, including type checking, unit tests, CLI self-tests, and E2E UI tests.
---

RetakeForge uses multiple layers of testing, from fast type checks to full UI automation.

## Type Checking

```bash
bun run check    # cargo check (~10-20s)
```

Fast feedback on Rust compilation errors without a full build. Run this after every edit.

## Unit Tests

```bash
bun run test     # cargo test (1,200+ Rust unit tests)
```

Covers GOP buffer operations, segment/take metadata, marker logic, timestamp normalization, and FLV stitching.

## CLI Self-Test

```bash
bun run cli:selftest   # Backend operations without the GUI
bun run cli:doctor     # Check prerequisites (Rust, FFmpeg, Bun, ports)
bun run cli:status     # Port status, OBS detection, log locations
```

The CLI tool exercises backend operations directly (segment creation, buffer queries, log parsing) without launching the Tauri webview.

## E2E Tests

Full UI testing via WebdriverIO + tauri-driver. Launches the actual app, clicks buttons, and captures screenshots.

```bash
bun run e2e:setup   # One-time: install tauri-driver
bun run e2e:build   # Build binary with bundled frontend
bun run e2e         # Run the WebdriverIO E2E suite (currently configured for Windows)
```

:::caution
E2E prerequisites (Windows only today; `e2e/wdio.conf.ts` targets `retakeforge.exe` and `msedgedriver.exe`):
- `tauri-driver` installed (`cargo install tauri-driver --locked`)
- Edge WebDriver matching your Edge version placed in `e2e/driver/msedgedriver.exe` (create `e2e/driver/` first)
- Built binary with `--features custom-protocol` (`bun run e2e:build`)

The dev binary loads from `localhost:5173` (Vite dev server), which is not available during E2E runs. Always use `bun run e2e:build`.
:::

Screenshots are saved to `e2e/screenshots/` for visual review.

### What E2E Tests Cover

- Layout switching and responsive behavior
- Button clicks: pause, resume, rewind, markers
- Help overlay toggle (F1 / ? key)
- OBS streaming integration (when OBS is available)
- Export dialog workflow

:::tip
Run `bun run check` before committing. It catches most issues in seconds and prevents broken builds in CI.
:::
