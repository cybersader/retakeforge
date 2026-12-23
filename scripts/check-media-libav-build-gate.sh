#!/usr/bin/env bash
# Run through with-media-libav.sh: find_ffmpeg can link these libraries, but RetakeForge must reject the unstaged prefix.
set -euo pipefail
repo=$(dirname -- "$(dirname -- "$(realpath -- "$0")")")
: "${FFMPEG_DIR:?Run this negative check through scripts/with-media-libav.sh}"
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
mkdir "$scratch/usr"
ln -s "$FFMPEG_DIR/include" "$scratch/usr/include"
ln -s "$FFMPEG_DIR/lib" "$scratch/usr/lib"
if FFMPEG_DIR="$scratch/usr" cargo check --locked --manifest-path "$repo/src-tauri/Cargo.toml" --features media-libav --lib >"$scratch/output" 2>&1; then
    echo 'Unqualified FFmpeg prefix unexpectedly passed the build gate' >&2
    exit 1
fi
if ! grep -F 'Unapproved media-libav build: FFMPEG_DIR is not the completed pinned source-build stage.' "$scratch/output"; then
    cat "$scratch/output" >&2
    exit 1
fi
