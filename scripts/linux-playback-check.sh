#!/usr/bin/env bash
# Prove that a finished Linux download shows delayed video on a clean system.
#
#   scripts/linux-playback-check.sh <file.rpm|file.deb|file.AppImage> <fedora|ubuntu> [output-dir]
#
# Two containers share a display and a loopback network:
#   app    a clean distribution image with only the package and its hard dependencies
#   tools  the display, a silent sound server, the synthetic video sender, and the pixel check
# Test tools stay out of the app container because FFmpeg or a desktop would bring in the very
# decoders this check exists to look for.
#
# Replay has to show delayed video on its first start, even with the slow software graphics of a
# build server. A person would not restart it, so the check does not either.
#
# Exit status: 0 delayed video was on screen, 1 it was not, 2 the check itself could not run.
set -euo pipefail

FEDORA_IMAGE="registry.fedoraproject.org/fedora:44@sha256:b8670ec4ae7a81d1494fc7e40e1aa8a4fc6b26646441ec48a162857456b90d86"
UBUNTU_IMAGE="docker.io/library/ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09"
MAX_STARTS=1

usage() { echo "usage: $0 <file.rpm|file.deb|file.AppImage> <fedora|ubuntu> [output-dir]" >&2; exit 2; }
[[ $# -ge 2 && -f "$1" ]] || usage
package=$(realpath "$1")
system=$2
out=${3:-playback-check}
case "$system" in
  fedora) image=$FEDORA_IMAGE ;;
  ubuntu) image=$UBUNTU_IMAGE ;;
  *) usage ;;
esac
case "$package:$system" in
  *.rpm:fedora) kind=rpm ;;
  *.deb:ubuntu) kind=deb ;;
  *.AppImage:*) kind=appimage ;;
  *) echo "Cannot install $(basename "$package") on $system." >&2; exit 2 ;;
esac

here=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
engine=${CONTAINER_ENGINE:-docker}
read -ra extra <<< "${PLAYBACK_CONTAINER_ARGS:-}"
id="rf-playback-$$"
tools="$id-tools"
app="$id-app"
mkdir -p "$out"
# linux-camera-check.sh sets this, plugs in a virtual camera and lends plug_in, unplug and plug_in_second.
camera=
tools_extra=()
app_extra=()
if [[ ${CHECK:-} == camera ]]; then
  camera=yes
  extra+=(--device "$node" --device "$second")
  # Replay shows the live picture only if it can tell that nobody else sees the screen. See the mount below.
  extra+=(--cap-add SYS_ADMIN --security-opt apparmor=unconfined)
  tools_extra=(tesseract-ocr xclip)
  if [[ $system == fedora ]]; then app_extra=(ffmpeg-free); else app_extra=(ffmpeg); fi
fi

cleanup() {
  "$engine" rm -f "$app" >/dev/null 2>&1 || true
  "$engine" rm -f "$tools" >/dev/null 2>&1 || true
  "$engine" volume rm "$id" >/dev/null 2>&1 || true
}
trap cleanup EXIT

setup_failed() {
  echo "::error::Playback check could not run: $1" >&2
  for log in "$out"/setup-*.log; do
    [[ -f "$log" ]] && { echo "--- $log"; tail -n 40 "$log"; } >&2
  done
  exit 2
}

# The volume carries the X11, D-Bus and sound sockets. A shared IPC namespace keeps X11 shared memory working.
"$engine" volume create "$id" >/dev/null
common=(-d --init --security-opt label=disable -v "$id:/tmp/.X11-unix" ${extra[@]+"${extra[@]}"})
"$engine" run "${common[@]}" --name "$tools" --ipc shareable --shm-size 1g "$UBUNTU_IMAGE" \
  timeout -s KILL 1500 sleep infinity >/dev/null || setup_failed "could not start the tools container"
"$engine" run "${common[@]}" --name "$app" --ipc "container:$tools" --network "container:$tools" "$image" \
  timeout -s KILL 1500 sleep infinity >/dev/null || setup_failed "could not start the app container"

"$engine" cp "$here/linux-playback-check.py" "$tools:/check.py"
[[ -z $camera ]] || "$engine" cp "$here/linux-camera-check.py" "$tools:/camera.py"
"$engine" cp "$package" "$app:/tmp/$(basename "$package")"

prepare_tools() {
  "$engine" exec -e EXTRA="${tools_extra[*]-}" "$tools" bash -euc '
    export DEBIAN_FRONTEND=noninteractive
    apt-get -o Acquire::Retries=5 update -qq
    apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends xvfb xdotool ffmpeg dbus-daemon pipewire pipewire-pulse wireplumber python3 $EXTRA
    chmod 1777 /tmp/.X11-unix
    install -d -o 1000 -g 1000 -m 700 /rf
  '
  "$engine" exec --user 1000:1000 -e HOME=/rf "$tools" python3 /check.py prepare
}

# Hard dependencies only: a person who turned off weak or recommended packages must still get video.
install_app() {
  "$engine" exec -e CAMERA="$camera" -e KIND="$kind" -e SYSTEM="$system" -e FILE="/tmp/$(basename "$package")" -e EXTRA="${app_extra[*]-}" "$app" bash -euc '
    fedora_install() {
      dnf -y --setopt=retries=10 --setopt=install_weak_deps=False install "$@"
    }
    ubuntu_install() {
      export DEBIAN_FRONTEND=noninteractive
      apt-get -o Acquire::Retries=5 update -qq
      apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends "$@"
    }
    install -d -o 1000 -g 1000 -m 700 /rf /rf/run
    # One virtual screen of its own, without the graphics card of the build server.
    if [[ -n "$CAMERA" ]]; then mount -t tmpfs none /sys/class && mkdir /sys/class/drm /sys/class/video4linux; fi
    chmod 0755 "$FILE"
    if [[ -n "$EXTRA" ]]; then "${SYSTEM}_install" $EXTRA; fi
    case "$KIND" in
      rpm) fedora_install "$FILE" ;;
      deb) ubuntu_install "$FILE" ;;
      appimage)
        # An AppImage has no dependencies, so give it what every desktop has: GTK, graphics and a font.
        if [[ "$SYSTEM" == fedora ]]; then
          fedora_install gtk3 mesa-dri-drivers mesa-libEGL mesa-libGL libglvnd-gles mesa-libgbm libX11-xcb dejavu-sans-fonts
        else
          ubuntu_install libgtk-3-0t64 libgl1-mesa-dri libegl1 libgl1 libgles2 libgbm1 libx11-xcb1 fonts-dejavu-core
        fi
        exit 0 ;;
    esac
    for program in retakeforge retakeforge-cli; do
      if ldd "/usr/bin/$program" | grep "not found"; then
        echo "The package does not declare every library that $program needs."
        exit 1
      fi
    done
  '
}

prepare_tools > "$out/setup-tools.log" 2>&1 & tools_job=$!
install_app > "$out/setup-app.log" 2>&1 & app_job=$!
wait "$tools_job" || setup_failed "the display or test video could not be prepared"
wait "$app_job" || setup_failed "$(basename "$package") did not install cleanly on $system"

# Both menu entries are part of the package. A missing one fails the check after playback is tested.
menu_entries=present
if [[ "$kind" != appimage ]]; then
  "$engine" exec "$app" test -f /usr/share/applications/RetakeForge.desktop \
    -a -f /usr/share/applications/com.retakeforge.replay.desktop || menu_entries=missing
fi

# A package is started with the command from its own Replay menu entry when it has one.
start_app() {
  "$engine" exec -d --user 1000:1000 -w /rf \
    -e HOME=/rf -e XDG_RUNTIME_DIR=/rf/run -e DISPLAY=:99 -e GDK_BACKEND=x11 \
    -e DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/.X11-unix/bus \
    -e PULSE_SERVER=unix:/tmp/.X11-unix/pulse -e EGL_LOG_LEVEL=warning -e APPIMAGE_EXTRACT_AND_RUN=1 \
    -e KIND="$kind" -e FILE="/tmp/$(basename "$package")" \
    "$app" setsid bash -c '
      echo $$ > /rf/app.pid
      entry=/usr/share/applications/com.retakeforge.replay.desktop
      if [[ "$KIND" == appimage ]]; then
        command=("$FILE" --launcher replay)
      elif [[ -f "$entry" ]]; then
        read -ra command < <(sed -n "s/^Exec=//p" "$entry")
      else
        command=(retakeforge --launcher replay)
      fi
      "${command[@]}" > /rf/app.log 2>&1
      echo "The app exited with status $?" >> /rf/app.log
    '
}

# The process group covers the helpers that WebKit and the AppImage start.
stop_app() {
  "$engine" exec "$app" bash -c '
    group=$(cat /rf/app.pid)
    kill -TERM -- "-$group" 2>/dev/null
    for _ in {1..20}; do kill -0 -- "-$group" 2>/dev/null || exit 0; sleep 0.25; done
    kill -KILL -- "-$group" 2>/dev/null
    sleep 1
  ' || true
}

if [[ -n $camera ]]; then
  # On a real desktop, the person at the screen may use the cameras.
  for container in "$tools" "$app"; do "$engine" exec "$container" chmod 666 "$node" "$second"; done
  person() { "$engine" exec --user 1000:1000 -e HOME=/rf -e SCREEN=private -e PYTHONDONTWRITEBYTECODE=1 "$tools" timeout -s KILL 600 python3 /camera.py "$1"; }
  # The list of cameras of the system, which the mount above has hidden. It follows every plug.
  listed() { "$engine" exec "$app" bash -c 'cd /sys/class/video4linux && find . -type l -delete; find /sys/devices -maxdepth 6 -path "*/video4linux/video*" -name "video*" -exec ln -s {} . \;'; }
  sudo modprobe -r vivid
  steps() {
    listed && person camera && start_app && person first &&
      unplug && listed && person gone &&
      plug_in && listed && person camera && person back &&
      stop_app && start_app && person again &&
      plug_in_second && listed && person minute
  }
  status=0
  steps || status=1
  "$engine" cp "$tools:/rf/shots" "$out/shots" >/dev/null 2>&1 || true
  "$engine" cp "$app:/rf/app.log" "$out/app.log" >/dev/null 2>&1 || true
  # One Save made one clip, and FFmpeg can play it from the first to the last picture.
  "$engine" exec "$app" bash -c '
    cd /rf/.local/share/retakeforge/dvr-library || exit 1
    mapfile -t clips < <(find . -name "*.mp4")
    [[ ${#clips[@]} -eq 1 ]] || { find . ; echo "Expected one clip, found ${#clips[@]}."; exit 1; }
    ffprobe -v error -count_frames -show_entries stream=codec_name,width,height,nb_read_frames:format=duration -of compact "${clips[0]}"
    ffmpeg -v error -xerror -i "${clips[0]}" -f null -
    cp "${clips[0]}" /tmp/clip.mp4
  ' || status=1
  "$engine" cp "$app:/tmp/clip.mp4" "$out/clip.mp4" >/dev/null 2>&1 || true
  if [[ $status -eq 0 ]]; then
    echo "PASS: $(basename "$package") showed the camera on $system."
  else
    echo "::error::$(basename "$package") failed the camera check on $system."
    tail -n 25 "$out/app.log" 2>/dev/null || true
  fi
  exit "$status"
fi

starts=0
status=1
while [[ $status -eq 1 && $starts -lt $MAX_STARTS ]]; do
  starts=$((starts + 1))
  echo "Start $starts of at most $MAX_STARTS"
  [[ $starts -eq 1 ]] || stop_app
  start_app
  status=0
  "$engine" exec --user 1000:1000 -e HOME=/rf "$tools" timeout -s KILL 240 python3 /check.py check || status=$?
done

"$engine" cp "$tools:/rf/screen.png" "$out/screen.png" >/dev/null 2>&1 || true
"$engine" cp "$app:/rf/app.log" "$out/app.log" >/dev/null 2>&1 || true
if [[ $status -eq 0 && $starts -gt 1 ]]; then
  echo "::warning::$(basename "$package") needed $starts starts on $system before delayed video stayed on screen."
fi
if [[ $status -ne 0 && -f "$out/app.log" ]]; then
  echo "--- last lines from the app"
  tail -n 25 "$out/app.log"
fi
if [[ $status -eq 0 && $menu_entries == missing ]]; then
  echo "::error::$(basename "$package") plays video but does not install both menu entries."
  exit 1
fi
case $status in
  0) echo "PASS: $(basename "$package") showed delayed video on $system (start $starts)." ;;
  1) echo "::error::$(basename "$package") did not show delayed video on $system." ;;
  *) setup_failed "the pixel check stopped with status $status" ;;
esac
exit "$status"
