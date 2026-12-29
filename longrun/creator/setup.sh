#!/usr/bin/env bash
# Prepare a clean pair of containers for Creator Mode rehearsals with real OBS.
#
#   longrun/creator/setup.sh <file.deb|file.rpm> <ubuntu|fedora> [out-dir]
#
# Env:
#   RFID           container name prefix (default: cre)
#   SMALL_DISK_MB  if set (for example 85), mount an isolated tmpfs of that size at /rf/small
#   LIFE_SECONDS   container lifetime before kill (default: 21500, almost 6 hours)
#   CONTAINER_ENGINE  docker (default)
set -euo pipefail

FEDORA_IMAGE="registry.fedoraproject.org/fedora:44@sha256:b8670ec4ae7a81d1494fc7e40e1aa8a4fc6b26646441ec48a162857456b90d86"
UBUNTU_IMAGE="docker.io/library/ubuntu:24.04@sha256:541f4bc68ba6724c7bbf055e3f8e9fd1be134f690a5521a22e7904249ed82f09"

[[ $# -ge 2 && -f "$1" ]] || { echo "usage: $0 <file.deb|file.rpm> <ubuntu|fedora> [out-dir]" >&2; exit 2; }
package=$(realpath "$1")
system=$2
out=${3:-out}
case "$system" in
  fedora) image=$FEDORA_IMAGE ;;
  ubuntu) image=$UBUNTU_IMAGE ;;
  *) echo "Unsupported system: $system" >&2; exit 2 ;;
esac
case "$package:$system" in
  *.rpm:fedora) kind=rpm ;;
  *.deb:ubuntu) kind=deb ;;
  *) echo "Cannot install $(basename "$package") on $system." >&2; exit 2 ;;
esac

engine=${CONTAINER_ENGINE:-docker}
id=${RFID:-cre}
tools="$id-tools"
app="$id-app"
life=${LIFE_SECONDS:-21500}
mkdir -p "$out"

"$engine" rm -f "$app" "$tools" >/dev/null 2>&1 || true
"$engine" volume rm "$id" >/dev/null 2>&1 || true
"$engine" volume create "$id" >/dev/null

app_extra=()
if [[ -n "${SMALL_DISK_MB:-}" ]]; then
  bytes=$(( SMALL_DISK_MB * 1024 * 1024 ))
  app_extra+=(--mount "type=tmpfs,destination=/rf/small,tmpfs-size=${bytes}")
fi

common=(-d --init --security-opt label=disable -v "$id:/tmp/.X11-unix")
"$engine" run "${common[@]}" --name "$tools" --ipc shareable --shm-size 2g "$UBUNTU_IMAGE" \
  timeout -s KILL "$life" sleep infinity >/dev/null
"$engine" run "${common[@]}" ${app_extra[@]+"${app_extra[@]}"} --name "$app" \
  --ipc "container:$tools" --network "container:$tools" "$image" \
  timeout -s KILL "$life" sleep infinity >/dev/null

"$engine" cp "$package" "$app:/tmp/$(basename "$package")"

prepare_tools() {
  "$engine" exec "$tools" bash -euc '
    export DEBIAN_FRONTEND=noninteractive
    apt-get -o Acquire::Retries=5 update -qq
    apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends \
      xvfb openbox xdotool wmctrl ffmpeg obs-studio libgl1-mesa-dri dbus-daemon \
      pipewire pipewire-pulse wireplumber python3 tesseract-ocr imagemagick \
      fonts-dejavu-core ca-certificates
    chmod 1777 /tmp/.X11-unix
    install -d -o 1000 -g 1000 -m 700 /rf /rf/run /rf/obs-config /rf/out
  '
  # Start Xvfb :99 (RetakeForge) + openbox, Xvfb :98 (OBS), D-Bus, and PipeWire pulse audio.
  "$engine" exec -d --user 1000:1000 -e HOME=/rf -e XDG_RUNTIME_DIR=/rf/run "$tools" bash -c '
    Xvfb :99 -screen 0 1440x900x24 -ac +extension GLX +render -noreset >/rf/xvfb99.log 2>&1 &
    Xvfb :98 -screen 0 1280x720x24 -ac +extension GLX +render -noreset >/rf/xvfb98.log 2>&1 &
    dbus-daemon --session --address=unix:path=/tmp/.X11-unix/bus --nofork --nopidfile >/rf/dbus.log 2>&1 &
    for _ in {1..50}; do [[ -S /tmp/.X11-unix/X99 && -S /tmp/.X11-unix/X98 && -S /tmp/.X11-unix/bus ]] && break; sleep 0.2; done
    DISPLAY=:99 openbox >/rf/openbox.log 2>&1 &
    DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/.X11-unix/bus pipewire >/rf/pw.log 2>&1 &
    sleep 1
    DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/.X11-unix/bus wireplumber >/rf/wp.log 2>&1 &
    DBUS_SESSION_BUS_ADDRESS=unix:path=/tmp/.X11-unix/bus pipewire-pulse >/rf/pwp.log 2>&1 &
    for _ in {1..40}; do [[ -S /rf/run/pulse/native ]] && break; sleep 0.25; done
    if [[ -S /rf/run/pulse/native ]]; then ln -sf /rf/run/pulse/native /tmp/.X11-unix/pulse; fi
    wait
  '
  for _ in {1..60}; do
    "$engine" exec "$tools" test -S /tmp/.X11-unix/X99 -a -S /tmp/.X11-unix/X98 -a -S /tmp/.X11-unix/bus && break
    sleep 0.5
  done
}

install_app() {
  "$engine" exec -e KIND="$kind" -e SYSTEM="$system" -e FILE="/tmp/$(basename "$package")" "$app" bash -euc '
    fedora_install() {
      dnf -y --setopt=retries=10 --setopt=install_weak_deps=False install "$@"
    }
    ubuntu_install() {
      export DEBIAN_FRONTEND=noninteractive
      apt-get -o Acquire::Retries=5 update -qq
      apt-get -o Acquire::Retries=5 install -y -qq --no-install-recommends "$@"
    }
    install -d -o 1000 -g 1000 -m 700 /rf /rf/run /rf/exports
    if [[ -d /rf/small ]]; then chown 1000:1000 /rf/small && chmod 700 /rf/small; fi
    command -v useradd >/dev/null && { useradd -u 1000 -d /rf -M tester 2>/dev/null || true; }
    chmod 0755 "$FILE"
    case "$KIND" in
      rpm) fedora_install "$FILE" ffmpeg-free procps-ng ;;
      deb) ubuntu_install "$FILE" ffmpeg procps ;;
    esac
    for program in retakeforge retakeforge-cli; do
      if ldd "/usr/bin/$program" | grep "not found"; then
        echo "Missing shared library for $program" >&2
        exit 1
      fi
    done
  '
}

prepare_tools > "$out/setup-tools.log" 2>&1 & tools_job=$!
install_app > "$out/setup-app.log" 2>&1 & app_job=$!
wait "$tools_job" || { echo "::error::Creator tools setup failed"; tail -n 40 "$out/setup-tools.log"; exit 2; }
wait "$app_job" || { echo "::error::Creator app setup failed"; tail -n 40 "$out/setup-app.log"; exit 2; }

echo "READY $id ($system, $(basename "$package"))"
