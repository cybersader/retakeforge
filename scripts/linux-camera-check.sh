#!/usr/bin/env bash
# Prove that a finished Linux package shows a camera that is plugged into the computer.
#
#   scripts/linux-camera-check.sh <file.rpm|file.deb|file.AppImage> <fedora|ubuntu> [output-dir]
#
# The camera is a virtual one (v4l2loopback) with a test picture. Never run this on a computer with
# real cameras in use: it needs root to load and unload the module, and it owns /dev/video10 and /dev/video20.
# The test of one minute uses a second one (vivid), which sends its pictures as evenly as a real camera.
# On Ubuntu: sudo apt install v4l2loopback-dkms "linux-headers-$(uname -r)"
#
# The containers, the display and the start from the menu entry are those of linux-playback-check.sh.
# Only here, FFmpeg is installed next to the app, because a camera needs it.
set -euo pipefail

node=/dev/video10
second=/dev/video20
for module in v4l2loopback vivid; do
  [[ ! -e /sys/module/$module ]] || { echo "$module is already loaded, and this check would unload it." >&2; exit 2; }
done
[[ ! -e $node && ! -e $second ]] || { echo "$node or $second already exists. This check will not touch it." >&2; exit 2; }

# With exclusive_caps, it is a camera only while a picture is sent, like the one from OBS.
plug_in() {
  sudo modprobe v4l2loopback devices=1 video_nr=10 card_label="Test camera" exclusive_caps=1
  for _ in {1..50}; do [[ -c $node ]] && return; sleep 0.1; done
  return 1
}
unplug() { sudo modprobe -r v4l2loopback; }

plug_in_second() {
  sudo modprobe vivid n_devs=1 node_types=0x1 vid_cap_nr=20
  for _ in {1..50}; do [[ -c $second ]] && return; sleep 0.1; done
  return 1
}

export -f plug_in unplug plug_in_second
export node second CHECK=camera
# The containers have to know both devices from the start. The second one is pulled out again before the app starts.
{ plug_in && plug_in_second; } || { echo "The virtual camera could not be loaded." >&2; exit 2; }
trap 'unplug || true; sudo modprobe -r vivid || true' EXIT
"$(dirname "${BASH_SOURCE[0]}")/linux-playback-check.sh" "$@"
