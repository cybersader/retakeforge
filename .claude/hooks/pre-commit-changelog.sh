#!/bin/bash
# PreToolUse hook: enforce CHANGELOG.md discipline on code commits.
# Blocks `git commit` if staged diff touches source, manifests or lockfiles
# but CHANGELOG.md is NOT also staged.
#
# Skips docs-only, knowledge-base-only, .claude-only, and config-only commits.

# Read hook JSON from stdin (ignored; we act on git state, not args)
cat >/dev/null 2>&1

STAGED=$(git diff --cached --name-only 2>/dev/null)

# Nothing staged → let git commit itself fail cleanly, not our concern
if [[ -z "$STAGED" ]]; then
  exit 0
fi

# Does the staged set include code?
CODE_CHANGED=0
while IFS= read -r f; do
  case "$f" in
    src/*|src-tauri/*|Cargo.toml|Cargo.lock|package.json|bun.lock|bun.lockb|package-lock.json|docs-site/src/*)
      CODE_CHANGED=1
      break
      ;;
  esac
done <<< "$STAGED"

if [[ $CODE_CHANGED -eq 0 ]]; then
  exit 0
fi

# Code changed; check whether CHANGELOG.md is also staged
if echo "$STAGED" | grep -qx "CHANGELOG.md"; then
  exit 0
fi

# Emit blocking message on stderr so commit tools surface it
cat >&2 <<EOF
⛔ CHANGELOG: code changes staged without CHANGELOG.md update.

Staged changes include source code, a manifest or a lockfile, but not
CHANGELOG.md. Per project convention, every code commit must include a
CHANGELOG.md entry.

Fix:
  1. Add a line under [Unreleased] in CHANGELOG.md describing this change
  2. git add CHANGELOG.md
  3. Re-run the commit

To override for a genuinely CHANGELOG-irrelevant code tweak, bypass this
hook intentionally, though that should be rare.
EOF

exit 2
