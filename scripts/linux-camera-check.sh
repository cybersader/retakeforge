#!/usr/bin/env bash
# Prove that a finished Linux package shows a camera that is plugged into the computer.
#
#   scripts/linux-camera-check.sh <file.rpm|file.deb|file.AppImage> <fedora|ubuntu> [output-dir]
#
# The camera is a virtual one (v4l2loopback) with a test picture. Never run this on a computer with
# real cameras in use: it needs root to load and unload the module, and it owns /dev/video10.
# On Ubuntu: sudo apt install v4l2loopback-dkms "linux-headers-$(uname -r)"
#
# The containers, the display and the start from the menu entry are those of linux-playback-check.sh.
# Only here, FFmpeg is installed next to the app, because a camera needs it.
set -euo pipefail

node=/dev/video10
[[ ! -e /sys/module/v4l2loopback ]] || { echo "v4l2loopback is already loaded, and this check would unload it." >&2; exit 2; }
[[ ! -e $node ]] || { echo "$node already exists. This check will not touch it." >&2; exit 2; }

# With exclusive_caps, it is a camera only while a picture is sent, like the one from OBS.
plug_in() {
  sudo modprobe v4l2loopback devices=1 video_nr=10 card_label="Test camera" exclusive_caps=1
  for _ in {1..50}; do [[ -c $node ]] && break; sleep 0.1; done
  sudo chmod 666 "$node"
}
unplug() { sudo modprobe -r v4l2loopback; }

export -f plug_in unplug
export node CHECK=camera
plug_in || { echo "The virtual camera could not be loaded." >&2; exit 2; }
trap 'unplug || true' EXIT
"$(dirname "${BASH_SOURCE[0]}")/linux-playback-check.sh" "$@"
