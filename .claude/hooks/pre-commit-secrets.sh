#!/bin/bash
# Pre-commit secret scanner
# Scans staged files for patterns that look like secrets or credentials.
# Installed as a git pre-commit hook and used by repository automation hooks.
#
# Two severity levels:
#   BLOCK (exit 2) - Actual secret values, sensitive files, local paths
#   WARN  (exit 0) - Generic keywords that are often false positives in code
#
# Exits with status 2 (not 1) so PreToolUse automation hooks block and surface
# stderr (settings.json runs this with `1>&2`). The standalone .git/hooks/pre-commit
# hook blocks on any non-zero status, so exit 2 works there too.

STAGED_FILES=$(git diff --cached --name-only --diff-filter=ACM 2>/dev/null)

if [ -z "$STAGED_FILES" ]; then
    exit 0
fi

# Files that contain these patterns as documentation/scanning rules (not secrets)
ALLOWLIST_FILES=(
    ".claude/hooks/pre-commit-secrets.sh"
)

is_allowlisted() {
    local file="$1"
    for allowed in "${ALLOWLIST_FILES[@]}"; do
        if [ "$file" = "$allowed" ]; then
            return 0
        fi
    done
    return 1
}

# --- HARD BLOCK patterns: actual secret values, not variable names ---
BLOCK_PATTERNS=(
    'BEGIN (RSA|DSA|EC|OPENSSH) PRIVATE KEY'
    'untrusted comment: (rsign|minisign) (encrypted )?secret key'
    'dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5'
    'dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5'
    'dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWduIHNlY3JldCBrZXk'
    'dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHNlY3JldCBrZXk'
    'ghp_[a-zA-Z0-9]{36}'
    'gho_[a-zA-Z0-9]{36}'
    'github_pat_[a-zA-Z0-9]{20,}'
    'sk-[a-zA-Z0-9]{32,}'
    'AKIA[0-9A-Z]{16}'
)

# --- WARN patterns: generic keywords that appear in code as variable names ---
WARN_PATTERNS=(
    'password\s*[:=]'
    'secret\s*[:=]'
    'api[_-]?key\s*[:=]'
    'token\s*[:=]'
    'private[_-]?key'
    'access[_-]?token'
    'client[_-]?secret'
    'bearer [a-zA-Z0-9._\-]+'
)

# Patterns that reveal THIS machine's layout
# Uses actual local username/hostname - not generic patterns that would
# false-positive on other people's code or documentation examples
LOCAL_USER=$(whoami 2>/dev/null || echo "__none__")
LOCAL_HOST=$(hostname 2>/dev/null || echo "__none__")
# Also check the Windows-side username (capitalized) on WSL
WIN_USER=$(cmd.exe /c "echo %USERNAME%" 2>/dev/null | tr -d '\r' || echo "__none__")

PATH_PATTERNS=()
if [ "$LOCAL_USER" != "__none__" ]; then
    PATH_PATTERNS+=("/home/$LOCAL_USER")
    PATH_PATTERNS+=("/mnt/c/Users/$LOCAL_USER")
    PATH_PATTERNS+=("/mnt/c/Users/${LOCAL_USER^}")  # capitalized
fi
if [ -n "$WIN_USER" ] && [ "$WIN_USER" != "__none__" ] && [ "$WIN_USER" != "%USERNAME%" ]; then
    PATH_PATTERNS+=("C:\\\\Users\\\\$WIN_USER")
    PATH_PATTERNS+=("/mnt/c/Users/$WIN_USER")
fi
if [ "$LOCAL_HOST" != "__none__" ]; then
    # Skip generic OS default hostnames (e.g. fedora, localhost) that match ordinary docs.
    case "${LOCAL_HOST,,}" in
        localhost|localhost.localdomain|fedora|ubuntu|debian|archlinux|linux)
            ;;
        *)
            PATH_PATTERNS+=("$LOCAL_HOST")
            ;;
    esac
fi

FOUND_BLOCKS=0
FOUND_WARNS=0

# --- Check BLOCK patterns (hard fail) ---
for pattern in "${BLOCK_PATTERNS[@]}"; do
    MATCHES=$(echo "$STAGED_FILES" | xargs grep -l -E "$pattern" 2>/dev/null)
    if [ -n "$MATCHES" ]; then
        for file in $MATCHES; do
            if ! is_allowlisted "$file"; then
                if [ "$FOUND_BLOCKS" -eq 0 ]; then
                    echo ""
                    echo "BLOCKED: Real secrets detected in staged files:"
                    echo ""
                fi
                FOUND_BLOCKS=1
                echo "  [$pattern] → $file"
            fi
        done
    fi
done

# --- Check for sensitive file types (hard fail) ---
SENSITIVE_FILES=$(echo "$STAGED_FILES" | grep -E '\.(env|pem|key|p12|pfx|keystore)$' 2>/dev/null)
if [ -n "$SENSITIVE_FILES" ]; then
    if [ "$FOUND_BLOCKS" -eq 0 ]; then
        echo ""
        echo "BLOCKED: Sensitive file types detected:"
        echo ""
    fi
    FOUND_BLOCKS=1
    for file in $SENSITIVE_FILES; do
        echo "  [sensitive file type] → $file"
    done
fi

# --- Check for local paths (hard fail) ---
for pattern in "${PATH_PATTERNS[@]}"; do
    MATCHES=$(echo "$STAGED_FILES" | xargs grep -l -E "$pattern" 2>/dev/null)
    if [ -n "$MATCHES" ]; then
        for file in $MATCHES; do
            if ! is_allowlisted "$file"; then
                if [ "$FOUND_BLOCKS" -eq 0 ]; then
                    echo ""
                    echo "BLOCKED: Local paths found in staged files:"
                    echo ""
                fi
                FOUND_BLOCKS=1
                echo "  [local path: $pattern] → $file"
            fi
        done
    fi
done

# --- Check WARN patterns (informational only) ---
for pattern in "${WARN_PATTERNS[@]}"; do
    MATCHES=$(echo "$STAGED_FILES" | xargs grep -l -i -E "$pattern" 2>/dev/null)
    if [ -n "$MATCHES" ]; then
        for file in $MATCHES; do
            if ! is_allowlisted "$file"; then
                if [ "$FOUND_WARNS" -eq 0 ]; then
                    echo ""
                    echo "WARNING: Possible sensitive keywords (review these):"
                    echo ""
                fi
                FOUND_WARNS=1
                echo "  [$pattern] → $file"
            fi
        done
    fi
done

# --- Results ---
if [ "$FOUND_BLOCKS" -eq 1 ]; then
    echo ""
    echo "Commit BLOCKED. Remove the flagged content, then try again."
    echo "If a file is a false positive, add it to ALLOWLIST_FILES in this script."
    echo ""
    exit 2
fi

if [ "$FOUND_WARNS" -eq 1 ]; then
    echo ""
    echo "Warnings found but commit allowed. Double-check these are not real secrets."
    echo ""
fi

exit 0
