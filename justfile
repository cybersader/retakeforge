# RetakeForge command runner
# Install just: cargo install just (or brew install just, or winget install Casey.Just)
# Usage: just <command>
# List all: just --list

# -- App -----------------------------------------

# Run the app with frontend HMR; manually restart after Rust or Tauri config changes
dev:
    bun start

# Type-check Rust code (fast, no full build)
check:
    bun run check

# Run Rust unit tests
test:
    bun run test

# Full production build with installer
build:
    bun run tauri:build

# -- Docs ----------------------------------------

# Interactive docs menu (preview, dev, share)
docs:
    bun run docs

# Docs dev server with hot reload
docs-dev:
    cd docs-site && bun x astro dev

# Build docs to static HTML
docs-build:
    cd docs-site && bun x astro build

# Share docs via Cloudflare tunnel (public temporary URL)
docs-share-public:
    bun run docs:share:cloudflare

# -- Testing -------------------------------------

# Check startup, TypeScript and Bun unit tests without building Rust
verify-fast:
    bun run verify:fast

# Run just the Bun unit tests
test-unit:
    bun run test:unit

# Run fast checks followed by locked Rust checks and tests
verify-ci:
    bun run verify:ci

# Run E2E tests (WebdriverIO + tauri-driver)
e2e:
    bun run e2e

# Build app for E2E testing
e2e-build:
    bun run e2e:build

# Quick backend self-test (no GUI)
selftest:
    bun run cli:selftest

# Check prerequisites (Rust, FFmpeg, bun, ports)
doctor:
    bun run cli:doctor

# Show system status
status:
    bun run cli:status

# -- CLI -----------------------------------------

# Run CLI with arguments (e.g., just cli segment list)
cli *args:
    bun run cli -- {{args}}

# Check OBS connection status
obs:
    bun run cli:obs

# Start OBS streaming
obs-start:
    bun run cli:obs:start

# Stop OBS streaming
obs-stop:
    bun run cli:obs:stop

# -- Logs ----------------------------------------

# Tail app logs
logs:
    bun run cli:logs

# View log info
logs-info:
    bun run cli:logs:info

# Clean old logs
logs-clean:
    bun run cli:logs:clean
