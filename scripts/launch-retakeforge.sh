#!/usr/bin/env bash
set -euo pipefail

# Decision flow:
# 1. Launch the newest runnable build immediately when its inputs are unchanged.
# 2. When no build exists, ask before opening a packaged build in Konsole.
# 3. When a build is stale, launch it anyway and notify. Rebuilding is the
#    shortcut's explicit Rebuild action or the --rebuild flag.
# Builds are always explicit and visible because RetakeForge builds are memory and
# I/O heavy. This launcher never starts an automatic or invisible build.
# NVIDIA and Wayland workarounds remain the application's responsibility.

# Resolve the repository from this script, independent of the caller's cwd.
SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd -P)"
REPO_DIR="$(cd -- "$SCRIPT_DIR/.." && pwd -P)"
TARGET_DIR="$REPO_DIR/src-tauri/target"

start_visible_build() {
    if ! command -v konsole >/dev/null 2>&1; then
        local message="Konsole is required to show the RetakeForge build. No build was started.

Run this command yourself in a visible terminal:
cd \"$REPO_DIR\" && bun run tauri:build:app"

        if command -v kdialog >/dev/null 2>&1; then
            kdialog --title "RetakeForge" --error "$message" 2>/dev/null || true
        elif command -v zenity >/dev/null 2>&1; then
            zenity --error --title="RetakeForge" --no-markup --text="$message" 2>/dev/null || true
        else
            printf '%s\n' "$message" >&2
        fi
        return 1
    fi

    # --hold keeps the visible terminal open after either success or failure.
    # The build itself runs only inside that terminal and is never detached invisibly.
    # Konsole starts a shell that does not load the interactive profile, so the
    # Rust and Bun toolchains are placed on PATH explicitly. Without this the
    # build fails with "failed to run 'cargo metadata'" even though cargo is
    # installed, because rustup installs it under ~/.cargo/bin and exports it
    # from ~/.cargo/env, which only interactive shells source here.
    nohup konsole --separate --hold --workdir "$REPO_DIR" \
        -e bash -lc '
            if [ -r "$HOME/.cargo/env" ]; then . "$HOME/.cargo/env"; fi
            for toolchain_bin in "$HOME/.cargo/bin" "$HOME/.bun/bin"; do
                case ":$PATH:" in
                    *":$toolchain_bin:"*) ;;
                    *) [ -d "$toolchain_bin" ] && PATH="$toolchain_bin:$PATH" ;;
                esac
            done
            export PATH

            for required in cargo bun; do
                if ! command -v "$required" >/dev/null 2>&1; then
                    printf '\''Cannot build: %s was not found on PATH.\n'\'' "$required"
                    printf '\''Install it or add its directory to PATH, then try again.\n'\''
                    exit 1
                fi
            done

            printf '\''Running: cd "%s" && bun run tauri:build:app\n\n'\'' "$1"
            cd "$1" || exit 1
            build_status=0
            bun run tauri:build:app || build_status=$?

            if [ "$build_status" -eq 0 ]; then
                # Detach the app from this window so closing the build log never
                # kills RetakeForge. The launcher re-runs itself to reuse the same
                # binary search order that a double click uses.
                printf '\''\nBuild finished. Starting RetakeForge.\n'\''
                setsid "$2" >/dev/null 2>&1 < /dev/null &
                printf '\''RetakeForge is starting. You can close this window.\n'\''
            else
                printf '\''\nBuild failed with status %s. RetakeForge was not started.\n'\'' "$build_status"
                printf '\''Scroll up to read the first error.\n'\''
            fi
        ' retakeforge-build "$REPO_DIR" "$SCRIPT_DIR/launch-retakeforge.sh" >/dev/null 2>&1 &
}

record_launch() {
    local binary="$1"
    local state_dir="$HOME/.local/state/retakeforge"
    local log_file="$state_dir/launcher.log"
    local log_tmp="$state_dir/launcher.log.tmp.$$"

    mkdir -p "$state_dir"
    printf '%s launch %s\n' "$(date --iso-8601=seconds)" "$binary" >> "$log_file"
    tail -n 200 "$log_file" > "$log_tmp"
    mv -f "$log_tmp" "$log_file"
}

launch_binary() {
    local binary="$1"
    shift
    record_launch "$binary"
    # The application still resolves its log directory relative to the working
    # directory, so a desktop launch from $HOME or / panics with a permission
    # error before any window appears. Running from the repository reproduces
    # the working directory that the development commands already use.
    cd "$REPO_DIR" || exit 1
    exec "$binary" "$@"
}

prompt_in_current_terminal() {
    local message="$1"
    local choices="$2"
    local reply=""

    printf '%s\n\n%s\n' "$message" "$choices" >&2
    if [[ ! -t 0 ]]; then
        return 3
    fi

    IFS= read -r reply || return 3
    printf '%s' "$reply"
}

prompt_no_build() {
    local message="$1"
    local rc=0
    local reply=""

    if command -v kdialog >/dev/null 2>&1; then
        if kdialog --title "RetakeForge" \
                --yes-label "Build now" --no-label "Cancel" \
                --yesno "$message" 2>/dev/null; then
            start_visible_build || true
            return 0
        else
            rc=$?
            case "$rc" in
                1|2) return 0 ;;
            esac
        fi
    fi

    if command -v zenity >/dev/null 2>&1; then
        if zenity --question --title="RetakeForge" --no-markup \
                --ok-label="Build now" --cancel-label="Cancel" \
                --text="$message" 2>/dev/null; then
            start_visible_build || true
            return 0
        else
            rc=$?
            case "$rc" in
                1) return 0 ;;
            esac
        fi
    fi

    if reply="$(prompt_in_current_terminal "$message" "Type B to build now, or press Enter to cancel:")"; then
        case "$reply" in
            [Bb]|[Bb][Uu][Ii][Ll][Dd]) start_visible_build || true ;;
        esac
        return 0
    fi

    printf '%s\n\nNo graphical dialog or interactive terminal was available. No build was started.\n' \
        "$message" >&2
    return 0
}

prompt_stale_build() {
    local message="$1"
    local rc=0
    local zenity_result=""
    local reply=""

    STALE_ACTION="cancel"

    if command -v kdialog >/dev/null 2>&1; then
        if kdialog --title "RetakeForge build is stale" \
                --yes-label "Launch anyway" --no-label "Rebuild" \
                --cancel-label "Cancel" --yesnocancel "$message" 2>/dev/null; then
            STALE_ACTION="launch"
            return 0
        else
            rc=$?
            case "$rc" in
                1) STALE_ACTION="build"; return 0 ;;
                2) STALE_ACTION="cancel"; return 0 ;;
            esac
        fi
    fi

    if command -v zenity >/dev/null 2>&1; then
        if zenity_result="$(zenity --question --title="RetakeForge build is stale" \
                --no-markup --ok-label="Launch anyway" --cancel-label="Cancel" \
                --extra-button="Rebuild" --text="$message" 2>/dev/null)"; then
            if [[ "$zenity_result" == "Rebuild" ]]; then
                STALE_ACTION="build"
            else
                STALE_ACTION="launch"
            fi
            return 0
        else
            rc=$?
            case "$rc" in
                1) STALE_ACTION="cancel"; return 0 ;;
            esac
        fi
    fi

    if reply="$(prompt_in_current_terminal "$message" \
            "Type L to launch anyway, R to rebuild, or press Enter to cancel:")"; then
        case "$reply" in
            [Ll]|[Ll][Aa][Uu][Nn][Cc][Hh]) STALE_ACTION="launch" ;;
            [Rr]|[Rr][Ee][Bb][Uu][Ii][Ll][Dd]) STALE_ACTION="build" ;;
            *) STALE_ACTION="cancel" ;;
        esac
        return 0
    fi

    printf '%s\n\nNo graphical dialog or interactive terminal was available. Canceling.\n' \
        "$message" >&2
}

# An explicit rebuild request never inspects existing builds. It is reachable
# from the shortcut's right click Rebuild action or by running this script with
# --rebuild, so recompiling is always a deliberate choice.
launcher_mode="studio"
pass_args=()
while (($#)); do
    case "$1" in
        --rebuild)
            start_visible_build || true
            exit 0
            ;;
        --replay)
            launcher_mode="replay"
            pass_args+=("--launcher" "replay")
            ;;
        --studio)
            launcher_mode="studio"
            pass_args+=("--launcher" "studio")
            ;;
        --launcher)
            if [[ -z "${2:-}" ]]; then
                printf 'Error: --launcher requires studio or replay.\n' >&2
                exit 2
            fi
            launcher_mode="$2"
            pass_args+=("--launcher" "$2")
            shift
            ;;
        --launcher=*)
            launcher_mode="${1#--launcher=}"
            pass_args+=("$1")
            ;;
        *)
            pass_args+=("$1")
            ;;
    esac
    shift
done

case "${launcher_mode,,}" in
    replay) app_display_name="RetakeForge Replay" ;;
    studio) app_display_name="RetakeForge" ;;
    *)
        printf 'Error: Invalid launcher mode "%s". Expected studio or replay.\n' "$launcher_mode" >&2
        exit 2
        ;;
esac

candidate=""

# Prefer packaged AppImages. When several exist, use the newest executable one.
if [[ -d "$TARGET_DIR" ]]; then
    while IFS= read -r -d '' record; do
        appimage="${record#* }"
        if [[ -f "$appimage" && -x "$appimage" ]]; then
            candidate="$appimage"
            break
        fi
    done < <(
        find "$TARGET_DIR" -type f -path '*/bundle/*' -name '*.AppImage' -executable \
            -printf '%T@ %p\0' | sort -z -nr
    )
fi

# Fall back to the release binary, then the debug binary.
if [[ -z "$candidate" ]]; then
    release_binary="$TARGET_DIR/release/retakeforge"
    debug_binary="$TARGET_DIR/debug/retakeforge"

    if [[ -f "$release_binary" && -x "$release_binary" ]]; then
        candidate="$release_binary"
    elif [[ -f "$debug_binary" && -x "$debug_binary" ]]; then
        candidate="$debug_binary"
    fi
fi

if [[ -z "$candidate" ]]; then
    no_build_message="No built RetakeForge application exists yet.

Build now opens a visible Konsole window and runs:
cd \"$REPO_DIR\" && bun run tauri:build:app

The terminal stays open when the build finishes so you can read the output. You can cancel the build from that window."
    prompt_no_build "$no_build_message"
    exit 0
fi

# Build inputs are deliberately explicit. Recursive source roots are pruned for
# target, node_modules, .git, and every dotfile directory.
build_inputs=()
for input in \
    "$REPO_DIR/src-tauri/src" \
    "$REPO_DIR/src-tauri/capabilities" \
    "$REPO_DIR/src-tauri/icons" \
    "$REPO_DIR/src-tauri/resources" \
    "$REPO_DIR/src-tauri/build.rs" \
    "$REPO_DIR/src-tauri/Cargo.toml" \
    "$REPO_DIR/src-tauri/Cargo.lock" \
    "$REPO_DIR/src-tauri/tauri.conf.json" \
    "$REPO_DIR/src" \
    "$REPO_DIR/public" \
    "$REPO_DIR/package.json" \
    "$REPO_DIR/package-lock.json" \
    "$REPO_DIR/bun.lockb" \
    "$REPO_DIR/tsconfig.json" \
    "$REPO_DIR/index.html"; do
    if [[ -e "$input" ]]; then
        build_inputs+=("$input")
    fi
done

shopt -s nullglob
vite_configs=("$REPO_DIR"/vite.config "$REPO_DIR"/vite.config.*)
shopt -u nullglob
for input in "${vite_configs[@]}"; do
    if [[ -f "$input" ]]; then
        build_inputs+=("$input")
    fi
done

find_newer_input() {
    find "${build_inputs[@]}" \
        \( -type d \( -name target -o -name node_modules -o -name .git -o -name '.*' \) -prune \) -o \
        \( -type f -newer "$candidate" -print -quit \) 2>/dev/null || true
}

# This early-exit scan is the common path. It stops at the first newer input and
# avoids sorting or collecting the source tree when the build is current.
newer_input="$(find_newer_input)"
if [[ -z "$newer_input" ]]; then
    launch_binary "$candidate" "${pass_args[@]}"
fi

# Only a stale build pays for a complete pass over changed inputs. Track the
# newest timestamp in place rather than sorting every path.
newest_changed_path="$newer_input"
newest_changed_epoch="$(stat -c '%Y' -- "$newer_input" 2>/dev/null || printf '0')"
newest_changed_sort_key="$(stat -c '%y' -- "$newer_input" 2>/dev/null || printf '0000-00-00 00:00:00.000000000 +0000')"
while IFS= read -r -d '' changed_path; do
    changed_epoch="$(stat -c '%Y' -- "$changed_path" 2>/dev/null || printf '0')"
    changed_sort_key="$(stat -c '%y' -- "$changed_path" 2>/dev/null || printf '0000-00-00 00:00:00.000000000 +0000')"
    if [[ "$changed_sort_key" > "$newest_changed_sort_key" ]]; then
        newest_changed_epoch="$changed_epoch"
        newest_changed_sort_key="$changed_sort_key"
        newest_changed_path="$changed_path"
    fi
done < <(
    find "${build_inputs[@]}" \
        \( -type d \( -name target -o -name node_modules -o -name .git -o -name '.*' \) -prune \) -o \
        \( -type f -newer "$candidate" -print0 \) 2>/dev/null || true
)

binary_epoch="$(stat -c '%Y' -- "$candidate")"
binary_timestamp="$(date --date="@$binary_epoch" '+%Y-%m-%d %H:%M:%S %Z')"
changed_timestamp="$(date --date="@$newest_changed_epoch" '+%Y-%m-%d %H:%M:%S %Z')"
changed_display="${newest_changed_path#"$REPO_DIR"/}"

stale_message="This RetakeForge build is stale because a build input changed more recently.

Build: $candidate
Build timestamp: $binary_timestamp
Newest changed source: $changed_display
Source timestamp: $changed_timestamp

Launch anyway uses the existing build. Rebuild opens a visible Konsole window and leaves it open when the build finishes."

# A double click always opens the app. Source timestamps drift for reasons that
# never change the binary, including commits, editor saves, and dependency
# metadata edits, so a stale build is launched rather than blocked behind a
# prompt. Rebuilding stays explicit through the shortcut's Rebuild action.
if command -v notify-send >/dev/null 2>&1; then
    notify-send --app-name="$app_display_name" --icon="retakeforge" \
        "$app_display_name may be out of date" \
        "Launching the existing build. Newest change: $changed_display. Right click the shortcut and choose Rebuild to recompile." \
        >/dev/null 2>&1 || true
fi

launch_binary "$candidate" "${pass_args[@]}"
