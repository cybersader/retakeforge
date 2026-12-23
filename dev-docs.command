#!/usr/bin/env bash
# Click-to-launch docs dev mode (macOS).
# Double-click in Finder to start the Astro Starlight dev server at
# http://localhost:4321/. First run installs deps.
cd "$(dirname "$0")/docs-site"
bun install
bun run dev
