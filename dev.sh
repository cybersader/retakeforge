#!/usr/bin/env bash
# Linux / Unix launcher for RetakeForge in development mode (Forge UI, live backend).
#   dev.sh      -> Default RetakeForge desktop app
#   dev-docs.sh -> Documentation website (Astro Starlight)
# Run from a desktop terminal: ./dev.sh (requires a graphical session for the Tauri window).
# Frontend HMR stays active; manually restart this command after Rust or Tauri config changes.
# For browser-only UI development without Tauri, run `bun run dev`.
cd "$(dirname "$0")"
export VITE_UI=forge
export VITE_DATA=live
bun start
