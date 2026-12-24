# Contributing to RetakeForge

Thank you for your interest in contributing to RetakeForge.

## License

RetakeForge is licensed under the GNU Affero General Public License v3.0 or later ([LICENSE](LICENSE)). Contributions are accepted under the same license, AGPL-3.0-or-later. There is no separate contributor agreement to sign, and you keep the copyright to your work. Only submit work you have the right to share under that license.

## Getting Started

1. Fork `https://github.com/cybersader/retakeforge` and clone your fork.
2. Check your prerequisites (Rust 1.82+ stable, Bun, Node.js 22+ with npm, FFmpeg, and platform Tauri build libraries including `patchelf` on Linux for AppImage builds):
   ```bash
   bun run prereqs
   ```
3. Install dependencies and Git hooks:
   ```bash
   bun run setup
   ```
4. Start the desktop app in development mode:
   ```bash
   bun start
   ```
   `bun start` uses Tauri's `--no-watch` mode so Vite provides frontend HMR without leaving orphan Rust processes on Linux. After editing Rust, `Cargo.toml`, or Tauri config, let compilation finish, stop the foreground run, and manually restart `bun start` once.

The [developer setup guide](docs-site/src/content/docs/development/setup.md) covers log levels and faster ways to iterate, and the [scripts reference](docs-site/src/content/docs/development/scripts.md) lists every command.

## Project Structure

```text
retakeforge/
├── src/                 # Frontend (SolidJS + TypeScript)
├── src-tauri/           # Backend (Rust + Tauri 2)
├── docs/assets/         # Pictures used in the README
├── docs-site/           # Public documentation site (Astro Starlight)
├── knowledge-base/      # Core product principles, terminology, and anti-patterns
├── scripts/             # Build, verification, and unit test scripts
├── e2e/                 # WebdriverIO end-to-end tests (currently Windows Edge WebView2)
└── package.json
```

## Before Opening a Pull Request

Run the verification gates that cover your changes:

- **Frontend, scripts, and contracts (fast, no Rust build):**
  ```bash
  bun run verify:fast
  bun run build
  ```
- **Rust formatting, compilation, and tests:**
  ```bash
  cd src-tauri && cargo fmt -- --check
  bun run check:rust
  bun run test:rust
  ```
- **Documentation site (if editing `docs-site/`):**
  ```bash
  cd docs-site && bun install && bun test ./scripts/physical-remotes.test.mjs && bun run build
  ```

## Product and Engineering Guidelines

- Review [knowledge-base/03-reference/first-principles.md](knowledge-base/03-reference/first-principles.md), [knowledge-base/03-reference/terminology.md](knowledge-base/03-reference/terminology.md), and [knowledge-base/03-reference/anti-patterns.md](knowledge-base/03-reference/anti-patterns.md) before proposing architectural or UI changes.
- Keep the DVR and curation core sport-agnostic. Domain-specific fields and workflows belong in Domain Packs.
- Keep local capture, Live Delay, and Save offline-first.
- Keep cuts and export non-destructive and codec-copy by default.
- Use conventional commits (`feat:`, `fix:`, `docs:`, `refactor:`, `test:`, `chore:`).
- Do not add AI tool attribution or `Co-Authored-By` trailers to commit messages, PRs, or docs.
- Update `CHANGELOG.md` under `[Unreleased]` for user-facing changes.
- Never commit secrets, personal paths, local machine names, or personal screenshots.

## Reporting Bugs and Requesting Features

Open a GitHub Issue on `https://github.com/cybersader/retakeforge/issues` with your OS, app version, reproduction steps, and redacted logs. For security vulnerabilities, see [SECURITY.md](SECURITY.md) instead of opening a public issue.
