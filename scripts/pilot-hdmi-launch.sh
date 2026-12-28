#!/usr/bin/env bash
set -euo pipefail

usage() {
  printf '%s\n' \
    'Usage: bun run pilot:hdmi [--check-only] [--delay 12|45] [--binary PATH]' \
    'Launch the Linux OBS-to-HDMI pilot with a fresh disposable profile.' \
    '  --source obs|direct  Use OBS (default) or Direct Camera (bun run pilot:direct).' \
    '  --check-only   Read-only checks. Never starts the app or changes OBS.' \
    '  --delay 12|45  Target seconds (default 12). Choose the matching button on screen.' \
    '  --binary PATH  Trusted RetakeForge desktop build with bundled assets.' \
    '                 Default: src-tauri/target/{release,debug}/retakeforge.' \
    '  --help         Show this help.'
}

invalid() { printf 'Error: %s. See --help.\n' "$1" >&2; exit 2; }
check_only=false
source=obs
delay=12
binary=''
while (($#)); do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --check-only) check_only=true ;;
    --source)
      case "${2:-}" in obs|direct) source=$2 ;; *) invalid '--source requires obs or direct' ;; esac
      shift ;;
    --delay)
      case "${2:-}" in 12|45) delay=$2 ;; *) invalid '--delay requires 12 or 45' ;; esac
      shift ;;
    --binary)
      [[ -n ${2:-} && $2 != -* ]] || invalid '--binary requires a path'
      binary=$2
      shift ;;
    *) invalid "Unknown option: $1" ;;
  esac
  shift
done

# Resolve retained clips before changing directory or isolating the desktop profile.
persistent_data=${XDG_DATA_HOME:-}
if [[ $persistent_data != /* || $persistent_data/ == */../* ]]; then
  persistent_data=$HOME/.local/share
fi
library_dir=${RETAKEFORGE_DVR_LIBRARY_DIR:-$persistent_data/retakeforge/dvr-library}
export_dir=${RETAKEFORGE_DVR_EXPORT_DIR:-$persistent_data/retakeforge/exports}
[[ $library_dir = /* ]] || library_dir=$PWD/$library_dir
printf 'Persistent clip library: %s\n' "$library_dir"

if [[ $source == direct ]]; then
  printf '%s\n' \
    'Direct Camera Pilot: Confirm that you see the start screen on the TV.' \
    'Press the name of the camera at the bottom to pick your USB webcam or HDMI capture card. Run "Test the camera" there, or choose the video from OBS if needed.'
  printf 'Live Delay: press "Start the delay", wait, then press "Play from here, %s seconds late".\n' "$delay"
  printf 'Test Look-Back with -10s, 0.25x or 0.5x and Frames. Select Live to return to Live Delay.\n'
else
  printf 'Live Delay target: %s seconds. Confirm that you see the start screen on the TV, press "Start the delay", wait, then press "Play from here, %s seconds late".\n' "$delay" "$delay"
fi
if [[ $delay == 45 ]]; then
  printf 'Use a separate cold run after the 12-second pilot and a buffer capacity check.\n'
fi
if [[ $source == obs ]]; then
  printf '%s\n' \
    'Use a disposable OBS profile, offline with radios and Ethernet off. Mirror two displays at 1080p60, TV game mode, HDMI audio.' \
    'OBS Program: 1080p30 CFR, x264 High veryfast zerolatency, 8000 kbps CBR, fixed 1s IDR / 30 frames, 0 B-frames.' \
    'Scene cut and lookahead off, zero CTS, AAC-LC 48 kHz stereo 160 kbps. Disable OBS delay, replay, recording and WebSocket.' \
    'Custom Stream: rtmp://127.0.0.1:1935/live, key retake. Confirm the pilot owns port 1935 before streaming.'
fi

failed=0
if [[ -z $binary ]]; then
  root=$(CDPATH= cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd -P)
  for candidate in "$root"/src-tauri/target/{release,debug}/retakeforge; do
    if [[ -f $candidate && -x $candidate ]]; then binary=$candidate; break; fi
  done
fi
if [[ -f $binary && -x $binary ]]; then
  [[ $binary = /* ]] || binary=$PWD/$binary
  printf 'Desktop executable: %s (requires bundled assets, not a dev server).\n' "$binary"
else
  printf 'No executable desktop build found%s. Pass --binary PATH or build from the project root:\n' "${binary:+ at $binary}" >&2
  printf '%s\n' 'bun run tauri:build:app' >&2
  failed=1
fi

# Inspect listeners without connecting to an existing receiver. Include wildcard binds.
if ! listeners=$(ss -H -ltn 'sport = :1935 and ( src 127.0.0.1 or src 0.0.0.0 or src [::] or src [::ffff:127.0.0.1] )'); then
  if [[ $source == direct ]]; then
    printf 'Advisory: Cannot check TCP port 1935 for optional video from OBS. Direct Camera does not need it.\n' >&2
  else
    printf 'Cannot check TCP port 1935. Ensure the Linux ss tool (iproute2) is available.\n' >&2
    failed=1
  fi
elif [[ -n $listeners ]]; then
  if [[ $source == direct ]]; then
    printf 'Advisory: TCP port 1935 is busy. Direct Camera can continue without the video from OBS.\n' >&2
  else
    printf 'Warning: TCP port 1935 is busy or reserved by a wildcard listener. Check the receiver before retrying.\n' >&2
    failed=1
  fi
else
  printf 'No conflicting TCP listener detected for 127.0.0.1:1935.\n'
fi

connected=false
for status in /sys/class/drm/card*-HDMI-*/status; do
  if [[ -r $status ]] && read -r state < "$status" && [[ $state == connected ]]; then
    connector=${status%/status}
    printf 'HDMI connected: %s (mirror not verified).\n' "${connector##*/}"
    connected=true
  fi
done
if ! $connected; then
  printf 'Warning: no connected HDMI detected. This may be a headless host or DRM may be unavailable.\n'
fi
if [[ $source == direct ]]; then
  # Read labels only. The in-app check determines which nodes can actually capture.
  have_obs=false
  have_other=false
  for label in /sys/class/video4linux/video*/name; do
    [[ -r $label ]] && IFS= read -r name < "$label" && [[ -n $name ]] || continue
    node=${label%/name}
    name=${name//[![:print:]]/ }
    # Use UTF-8 bytes: Bash expands Unicode escapes to literal text in the C locale.
    printf 'Video node /dev/%s: %s\n' "${node##*/}" "${name//[$'\xc2\xb7\xe2\x80\xa2\xe2\x88\x99']/ }"
    if [[ $name == 'OBS Virtual Camera' ]]; then have_obs=true; else have_other=true; fi
  done
  if ! $have_other; then
    if $have_obs; then printf 'Only OBS Virtual Camera is visible.\n'; fi
    printf 'Advisory: No physical camera detected. Plug in a USB camera or use the video from OBS.\n'
  fi
  if [[ -r /dev/dri/renderD128 && -w /dev/dri/renderD128 ]]; then
    printf 'Hardware video: /dev/dri/renderD128 is accessible. Run "Test the camera" to verify encoding.\n'
  else
    printf 'Advisory: /dev/dri/renderD128 is missing or inaccessible. Hardware encoding may be unavailable.\n'
  fi
fi
for tool in obs ffmpeg ffprobe; do
  if path=$(type -P "$tool"); then
    printf '%s: %s\n' "$tool" "$path"
  elif [[ $source == direct && $tool == ffmpeg ]]; then
    printf 'Error: ffmpeg not found on PATH. Direct Camera requires ffmpeg.\n' >&2
    failed=1
  else
    printf 'Advisory: %s not found on PATH. Check your local installation.\n' "$tool"
  fi
done

if ((failed)); then exit 1; fi
if $check_only; then
  printf 'Launcher checks passed. No app started. This does not verify HDMI playback.\n'
  exit 0
fi
if ((EUID == 0)); then printf 'Run the pilot as a normal desktop user, not root.\n' >&2; exit 1; fi

# Match the desktop's NVIDIA WebKitGTK guard before the driver loads. With no
# display hints, libwayland still tries wayland-0. Do not redirect the session.
session_type=${XDG_SESSION_TYPE:-}
if [[ -z $session_type && ! -v WAYLAND_DISPLAY && -z ${DISPLAY:-} &&
      -n ${XDG_RUNTIME_DIR:-} && -S $XDG_RUNTIME_DIR/wayland-0 ]]; then
  session_type=wayland
fi
backends=${GDK_BACKEND-wayland}
if [[ $OSTYPE == linux* && ! -v __NV_DISABLE_EXPLICIT_SYNC &&
      ( -e /proc/driver/nvidia/version || -e /sys/module/nvidia_drm ) &&
      ( ${session_type,,} == wayland || -n ${WAYLAND_DISPLAY:-} ) &&
      ${backends,,} =~ (^|,)[[:space:]]*wayland[[:space:]]*(,|$) ]]; then
  export __NV_DISABLE_EXPLICIT_SYNC=1
fi

umask 077
base=${TMPDIR:-/tmp}
[[ $base = /* ]] || base=$PWD/$base
pilot=$(mktemp -d -- "$base/retakeforge-hdmi-pilot.XXXXXX")
printf 'Disposable profile (left in place): %s\n' "$pilot"
# Keep the existing desktop session and runtime directory. Never recursively remove a profile.
cd -- "$pilot"
export RETAKEFORGE_DVR_LIBRARY_DIR="$library_dir"
export RETAKEFORGE_DVR_EXPORT_DIR="$export_dir"
# Name the throwaway profile so the app refuses to keep clips in it.
export RETAKEFORGE_DISPOSABLE_PROFILE="$pilot"
export HOME="$pilot" TMPDIR="$pilot"
export XDG_CONFIG_HOME="$pilot/config" XDG_DATA_HOME="$pilot/data"
export XDG_CACHE_HOME="$pilot/cache" XDG_STATE_HOME="$pilot/state"
unset RETAKEFORGE_LAUNCHER
# direct is what the installed app does. obs leaves the cameras out.
export RETAKEFORGE_DVR_PILOT=1 RETAKEFORGE_DVR_SOURCE="$source" RETAKEFORGE_RTMP_PORT=1935

proof_hint() {
  printf '\nFor a completed run, from the project root use your own evidence files (trace delay_ms must be %s000):\n' "$delay"
  printf '%s\n' 'node scripts/hdmi-delay-proof.mjs witness.csv trace.jsonl'
  printf '# Not supported by the current positional reducer: node scripts/hdmi-delay-proof.mjs --witness <csv> --trace <jsonl> --delay %s\n' "$delay"
}
trap proof_hint EXIT
"$binary"
