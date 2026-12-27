#!/usr/bin/env bash
# Put pinned copies of the AppImage tools where the Tauri bundler looks before it downloads anything.
# Without this, Tauri fetches whatever the upstream projects publish that day. The names belong to the pinned
# Tauri CLI: a new CLI can look for other names, and would then download its own copies without saying so.
# The GTK and GStreamer scripts are not here because the CLI carries them.
#
#   scripts/appimage/fetch-tools.sh [runtime-file]
#
# With an argument it also fetches the AppImage runtime, the small program at the start of the file.
set -euo pipefail

tools="${XDG_CACHE_HOME:-$HOME/.cache}/tauri"
mkdir -p "$tools"

fetch() {
  local target=$1 sha=$2 url=$3
  if ! sha256sum --check --status <<< "$sha  $target" 2>/dev/null; then
    mkdir -p "$(dirname "$target")"
    curl -fsSL --retry 5 --retry-all-errors -o "$target.download" "$url"
    sha256sum --check --quiet <<< "$sha  $target.download"
    mv "$target.download" "$target"
  fi
  chmod 755 "$target"
}

fetch "$tools/AppRun-x86_64" f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f \
  https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64
fetch "$tools/linuxdeploy-07333c6-x86_64/linuxdeploy-07333c6-x86_64.AppImage" 36a2d7e274d12e1050d0e9ecfe11d339ed54720b2bec464c286d53f8b07f5c62 \
  https://github.com/tauri-apps/binary-releases/releases/download/linuxdeploy-07333c6/linuxdeploy-x86_64.AppImage
fetch "$tools/linuxdeploy-plugin-appimage-x86_64/linuxdeploy-plugin-appimage.AppImage" 992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3 \
  https://github.com/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-x86_64.AppImage

if [[ $# -gt 0 ]]; then
  fetch "$1" 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
fi
