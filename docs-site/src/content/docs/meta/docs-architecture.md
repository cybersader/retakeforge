---
title: Docs Architecture
description: How the RetakeForge public documentation site is structured, built, and verified.
---

## Overview

The RetakeForge documentation site lives in `docs-site/` and is built with **Astro** and **Starlight** (using the Ion theme, custom Forge styles, and interactive Astro components: `SetupConfigurator.astro`, `RemoteKeyTester.astro`, and `CaptureLoopDemo.astro`). The build produces static HTML in `docs-site/dist/` that can be served by any static web host.

## Repository Layout

```text
docs-site/
├── astro.config.mjs             # Starlight config, sidebar, SITE_BASE / PUBLIC_REPO flags
├── scripts/
│   ├── physical-remotes.test.mjs # Unit tests for keymap parity and Setup Planner math
│   └── public-gate.mjs           # Post-build static link, wikilink, and leak verification gate
├── src/
│   ├── components/              # Interactive Astro tools (SetupConfigurator, RemoteKeyTester, CaptureLoopDemo)
│   ├── content.config.ts        # Public-by-default collection loader
│   ├── content/docs/
│   │   ├── index.mdx            # RetakeForge creator front door and doorway to /replay/
│   │   ├── replay/              # RetakeForge Replay hub (/replay/, /replay/setup/, /replay/hardware/, /replay/remotes/)
│   │   ├── early-access.md      # Alpha release status, platform caveats, and pilot feedback
│   │   ├── getting-started/     # Installation, OBS Setup, First Recording
│   │   ├── guides/              # Creator workflows, segments, hotkeys, export
│   │   ├── architecture/        # Engine overview, GOP buffer, modules, rendering
│   │   ├── reference/           # CLI, hotkeys, OBS settings, terminology
│   │   └── development/         # Maintenance Surface guide
│   ├── pages/                   # Query-preserving redirects for legacy Replay URLs
│   └── styles/                  # Custom Forge light/dark CSS
├── public/                      # Static assets and downloadable Flirc preset sheet
└── package.json                 # Bun lockfile (`bun.lock`) with pinned versions
```

## Build Modes and Safety Gate

By default, running `bun run build` inside `docs-site/` builds the public documentation site and runs `docs-site/scripts/public-gate.mjs`:

- `SITE_BASE` sets the URL subpath (defaults to `/`; for subpath hosting set `SITE_BASE=/docs/`).
- `SITE_URL` sets the canonical site origin for sitemaps (defaults to `http://localhost:4321`).
- `PUBLIC_REPO` enables GitHub header and "Edit page" links (defaults to enabled; set `PUBLIC_REPO=0` to disable).
- `PUBLIC_FEEDBACK_URL` or `PUBLIC_CONTACT_EMAIL` optionally wires the Setup Planner feedback link.

Run the verification tests and build gate locally:

```bash
cd docs-site
bun install
bun test ./scripts/physical-remotes.test.mjs
bun run build
```

`public-gate.mjs` fails closed if `dist/` contains excluded internal routes, broken internal links, unrewritten Markdown links, unresolved wikilink syntax outside code blocks, local `/home/` paths, or non-placeholder Tailscale hostnames.

## Links and Authoring Rules

- Use **relative file paths** for internal Markdown links: `[OBS Setup](../getting-started/obs-setup.md)`. Starlight rewrites these at build time for both `/` and subpath deployments.
- For Astro/MDX HTML links, prefix with `import.meta.env.BASE_URL`.
- Never use Obsidian wikilink syntax in `docs-site/`.

## Local Preview

```bash
cd docs-site
bun install
bun run dev
```

Opens at `http://localhost:4321` with hot reload.
