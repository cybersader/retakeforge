#!/usr/bin/env bash
# Click-to-launch docs dev mode (Linux / generic Unix).
# Run: ./dev-docs.sh
# Or wire to a .desktop file like the main `dev.sh` (template in
# docs-site/.../development/setup.md).
cd "$(dirname "$0")/docs-site"
bun install
bun run dev
