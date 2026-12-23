---
title: Contributing
description: How to contribute to RetakeForge and its documentation.
---

## License

RetakeForge is licensed under [AGPL-3.0-or-later](https://github.com/cybersader/retakeforge/blob/main/LICENSE). Contributions are accepted under the same license, AGPL-3.0-or-later. There is no separate contributor agreement to sign, and you keep the copyright to your work.

## Getting Started

1. Fork the [repository](https://github.com/cybersader/retakeforge) on GitHub.
2. Create a feature branch: `git checkout -b my-feature`.
3. Make your changes and run the verification checks.
4. Submit a pull request against `main`.

## Documentation Changes

Content lives in `docs-site/src/content/docs/`. Each page is a Markdown or MDX file with YAML frontmatter:

```yaml
---
title: Page Title
description: Brief description
---
```

### Preview Locally

```bash
cd docs-site
bun install
bun run dev
```

### Content Guidelines

- Keep pages concise and clear.
- Use callout boxes (`:::note`, `:::tip`, `:::caution`) for important information.
- Use **relative file links** for internal navigation: `[OBS Setup](../getting-started/obs-setup.md)`. Starlight rewrites these at build time so they work regardless of the `SITE_BASE` path.
- Specify the language on fenced code blocks.
- Avoid emojis, em dashes, and middle-dot separators in documentation copy.

## Code Changes

### Setup

```bash
bun install
bun run verify:fast   # Startup contracts, TypeScript checks, and Bun unit tests
bun run check         # Verify Rust compiles
bun run test          # Run Rust unit tests
bun start             # Frontend HMR; manual restart for Rust/Tauri changes
```

The development command uses Tauri's `--no-watch` mode. Let an active compile finish before stopping, then manually restart `bun start` once after backend or Tauri configuration changes.

### Commit Messages

Use conventional commits (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`) and do not include AI attribution or `Co-Authored-By` trailers.

### Before Submitting

1. `bun run verify:fast` and `bun run build` pass.
2. `bun run check` and `bun run test` pass for Rust changes.
3. New features include tests where applicable.
4. `CHANGELOG.md` and user-facing docs are updated when behavior changes.

## Project Structure

See [Architecture Overview](../architecture/overview.md) and [Testing Strategy](../development/testing.md) for how the codebase and tests are organized.

## Questions?

Open a [GitHub issue](https://github.com/cybersader/retakeforge/issues) for bugs or feature requests. For security issues, follow the private reporting instructions in root `SECURITY.md`.
