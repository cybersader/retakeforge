#!/usr/bin/env bash
# Keep src-tauri/target from growing without end. Cargo never deletes old incremental files and variants itself.
#
#   scripts/trim-build-output.sh         delete what can be rebuilt if it is larger than 15 GB
#   scripts/trim-build-output.sh --all   delete it at any size, for example after a release
#
# TARGET_LIMIT_GB changes the limit, and 0 turns it off. Finished programs and installers in target/release stay.
# cargo-guarded.sh runs this before a build and holds the build lock meanwhile (TRIM_LOCKED=1).
set -euo pipefail

target="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)/src-tauri/target"
limit="${TARGET_LIMIT_GB:-15}"
[[ "$limit" =~ ^[0-9]+$ ]] || { echo "trim-build-output: TARGET_LIMIT_GB must be a whole number" >&2; exit 64; }
[[ -d "$target" && ! -L "$target" ]] || exit 0
if [[ "${1:-}" != --all ]]; then
  (( limit > 0 )) || exit 0
  size=$(du -xs --block-size=1M "$target" 2>/dev/null | cut -f1)
  (( size > limit * 1024 )) || exit 0
fi
if [[ -z "${TRIM_LOCKED:-}" ]]; then
  exec 9>"${XDG_RUNTIME_DIR:-/tmp}/retakeforge-cargo-guard.lock"
  flock -n 9 || { echo "trim-build-output: a build is running, nothing was deleted" >&2; exit 75; }
fi
# Mount paths in this file write a space as \040.
if grep -qF " ${target// /\\040}" /proc/self/mountinfo 2>/dev/null; then
  echo "trim-build-output: something is mounted in $target, nothing was deleted" >&2; exit 70
fi
for part in debug release/deps release/build release/.fingerprint release/incremental; do
  [[ -d "$target/$part" && ! -L "$target/$part" ]] && rm -r --one-file-system -- "${target:?}/$part"
done
echo "trim-build-output: the build files that can be rebuilt are gone, the next build starts from the beginning" >&2
