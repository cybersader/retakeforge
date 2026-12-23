# RetakeForge Agent Guide

## Read First

- `knowledge-base/03-reference/first-principles.md`: canonical product and architecture rules.
- `knowledge-base/03-reference/terminology.md`: shared vocabulary across Creator Mode and Replay.
- `knowledge-base/03-reference/anti-patterns.md`: recurring design and engineering mistakes to avoid.
- `CLAUDE.md`: full contributor operating manual, setup, verification commands, and code map.

RetakeForge combines non-destructive creator retakes with OBS Studio and an extensible, sport-agnostic local DVR and live curation platform (**RetakeForge Replay**). Diving Forge is an optional Domain Pack, not a separate recorder.

## Alignment Helper

To pull scoped product rules into a task brief, run `node scripts/alignment-excerpt.mjs --scope <scope>` (for example `--scope architecture` or `--scope ux`). Run `node scripts/alignment-excerpt.mjs --check-budgets` to verify the three reference docs stay concise.

## Engineering and Safety

- No re-encoding for cuts or export: codec copy, keyframe-aligned GOPs, bounded memory. OBS WebSocket v5 controls OBS; RTMP carries media.
- Keep local Replay ingest, Live Delay, and Save offline-first with no cloud dependency.
- Follow `cargo fmt` and TypeScript lint conventions. Prefer `Result` to panics. Write clear, self-explanatory code and tests.
- Never bypass Git hooks (`--no-verify`), never add AI attribution or `Co-Authored-By` trailers, and never commit credentials or personal paths.
- Run `bun run verify:fast` for quick frontend, TypeScript, and unit checks, and `bun run verify:ci` for full default-feature verification including locked Rust checks and tests.
- Update `CHANGELOG.md` for user-facing changes.
