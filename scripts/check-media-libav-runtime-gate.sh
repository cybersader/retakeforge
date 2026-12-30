#!/usr/bin/env bash
# Run through with-media-libav.sh with the linked 'cargo test --lib --no-run' executable.
# glibc's loader ignores the executable's RPATH for the negative run only; no stage is modified.
set -euo pipefail
: "${FFMPEG_DIR:?Run through scripts/with-media-libav.sh}"
binary=$(realpath -- "${1:?Pass the linked library test executable}")
loader=$(LC_ALL=C readelf -l "$binary" | sed -n 's/.*Requesting program interpreter: \(.*\)\]/\1/p')
[[ -x "$loader" ]] || { echo 'Could not find the test executable interpreter' >&2; exit 1; }
clean=(env -u LD_LIBRARY_PATH -u LD_PRELOAD -u LD_AUDIT -u RETAKEFORGE_EXPECT_LIBAV_RUNTIME_REJECTION)
case_name=media_backend::tests::fixture::linked_runtime_gate_checks_registry_and_thumbnail_dispatch
approved=$("${clean[@]}" "$loader" --list "$binary")
unapproved=$("${clean[@]}" "$loader" --inhibit-rpath '' --list "$binary" 2>&1) || true
for name in libavcodec.so.62 libavformat.so.62 libavutil.so.60; do
    grep -F "$name => $FFMPEG_DIR/lib/$name" <<< "$approved"
    line=$(grep -F "$name => " <<< "$unapproved" || true)
    [[ -n "$line" && "$line" != *"$FFMPEG_DIR"* && "$line" != *'not found'* ]] || {
        echo "The runtime test needs separate system copies of the approved stage's SONAMEs ($name): ${line:-$unapproved}" >&2
        exit 1
    }
    printf '%s\n' "$line"
done
run_case() {
    local output
    if ! output=$("${clean[@]}" "$@" --exact "$case_name" --nocapture 2>&1); then
        printf '%s\n' "$output" >&2
        return 1
    fi
    printf '%s\n' "$output"
    grep -Fq "test $case_name ... ok" <<< "$output"
}
run_case "$binary"
run_case RETAKEFORGE_EXPECT_LIBAV_RUNTIME_REJECTION=1 "$loader" --inhibit-rpath '' "$binary"
