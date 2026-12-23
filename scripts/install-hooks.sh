#!/bin/bash
# Install git hooks for this repository
# Run this after cloning: bash scripts/install-hooks.sh

set -euo pipefail

# A custom hooks directory can be shared by unrelated repositories. Never write there.
if git config --get core.hooksPath >/dev/null; then
    echo "Refusing to install Git hooks: core.hooksPath is configured. Existing hooks were not changed." >&2
    exit 1
elif [[ $? -ne 1 ]]; then
    echo "Cannot determine core.hooksPath; refusing to install Git hooks." >&2
    exit 1
fi

# Linked worktrees share the repository's default hooks directory.
HOOKS_DIR="$(git rev-parse --git-common-dir)/hooks"
mkdir -p "$HOOKS_DIR"

pre_commit() {
cat << 'HOOK'
#!/bin/bash
SCRIPT="$(git rev-parse --show-toplevel)/.claude/hooks/pre-commit-secrets.sh"
if [ -f "$SCRIPT" ]; then
    bash "$SCRIPT"
    exit $?
fi
exit 0
HOOK
}

commit_msg() {
cat << 'HOOK'
#!/bin/bash
if grep -q -i "Co-Authored-By" "$1"; then
    echo ""
    echo "BLOCKED: Commit message contains Co-Authored-By line."
    echo "This project does not use AI co-author attribution."
    echo "Remove the Co-Authored-By line and try again."
    echo ""
    exit 1
fi
exit 0
HOOK
}

# Both historical hooks are unmarked. Match the whole template so a custom
# wrapper calling our scanner is not mistaken for a hook we own.
hooks=(pre-commit commit-msg)
for name in "${hooks[@]}"; do
    path="$HOOKS_DIR/$name"
    if [[ ! -e "$path" && ! -L "$path" ]]; then
        continue
    fi
    if [[ -L "$path" || ! -f "$path" ]] || ! "${name//-/_}" | cmp -s - "$path"; then
        echo "Refusing to replace unfamiliar $name hook. Existing hooks were not changed." >&2
        exit 1
    fi
done

for name in "${hooks[@]}"; do
    path="$HOOKS_DIR/$name"
    if [[ ! -e "$path" ]]; then
        "${name//-/_}" > "$path"
    fi
    chmod +x "$path"
done

echo "Git hooks installed:"
echo "  pre-commit  - Secret/path scanner"
echo "  commit-msg  - Blocks AI co-author attribution"
