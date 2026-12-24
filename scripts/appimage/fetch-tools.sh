#!/usr/bin/env bash
# Put pinned copies of the AppImage tools where the Tauri bundler looks before it downloads anything.
# Without this, Tauri fetches whatever the upstream projects publish that day.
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
    curl -fsSL --retry 5 --retry-all-errors -o "$target.download" "$url"
    sha256sum --check --quiet <<< "$sha  $target.download"
    mv "$target.download" "$target"
  fi
  chmod 755 "$target"
}

fetch "$tools/AppRun-x86_64" f30140a43a0a59e46db21bdefdf749b9e9f2c6946e92afabbacf98b8ae73fb4f \
  https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-x86_64
fetch "$tools/linuxdeploy-x86_64.AppImage" e762bea85c8eb0d4b3508d46e5c1f037f717d0f9303ae3b4aafc8b04991fa1ef \
  https://github.com/tauri-apps/binary-releases/releases/download/linuxdeploy/linuxdeploy-x86_64.AppImage
fetch "$tools/linuxdeploy-plugin-gtk.sh" 7804c9eef13e59bf2783aad9882ef9db8f3f3f9e8d631874b1d348d550a3693f \
  https://raw.githubusercontent.com/tauri-apps/linuxdeploy-plugin-gtk/dda522bce37387f1b853d9095713bfaa924c8423/linuxdeploy-plugin-gtk.sh
fetch "$tools/linuxdeploy-plugin-gstreamer.sh" c107b49d84edbffc6ab226ed1007e0626a4f7aa2c3a36b7782bef62351d49e94 \
  https://raw.githubusercontent.com/tauri-apps/linuxdeploy-plugin-gstreamer/2a2e67491c32995a3f279ad0ecbe77abd512b42a/linuxdeploy-plugin-gstreamer.sh
fetch "$tools/linuxdeploy-plugin-appimage.AppImage" 992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3 \
  https://github.com/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/1-alpha-20250213-1/linuxdeploy-plugin-appimage-x86_64.AppImage

if [[ $# -gt 0 ]]; then
  fetch "$1" 2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d \
    https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64
fi
