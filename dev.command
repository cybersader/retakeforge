#!/usr/bin/env bash
# Click-to-launch dev mode (macOS).
# Double-click this file from Finder to run `bun start`.
# Terminal.app opens with build progress + app logs. Frontend HMR remains active;
# manually restart after Rust or Tauri configuration changes. Close it to stop.
#
# First-time only: chmod +x dev.command (already done if checked out via git
# with executable bit preserved).
cd "$(dirname "$0")"
bun start
