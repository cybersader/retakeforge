#!/usr/bin/env bash
# Internal argv-only child for cargo-guarded.sh. Keeping shell expressions in a
# file prevents systemd-run from expanding them before Bash receives them.
set -u

mode="$1"
report="$2"
manifest="$3"
jobs="$4"
build_timeout="$5"
metrics_cg="$6"
expected_parent_cg="$7"
shift 7

workload_cg="$(cut -d: -f3 /proc/self/cgroup)"
if [ -n "$expected_parent_cg" ]; then
    case "$workload_cg" in
        "$expected_parent_cg"/*) ;;
        *)
            printf 'rc=70\noom_kills=0\npeak_bytes=0\nworkload_cg=%s\n' "$workload_cg" > "$report"
            exit 70
            ;;
    esac
fi
if [ -z "$metrics_cg" ]; then
    metrics_cg="$workload_cg"
fi
cg="/sys/fs/cgroup${metrics_cg}"
export CARGO_BUILD_JOBS="$jobs"

if [ "$mode" = "cargo" ]; then
    subcommand="$1"
    shift
    timeout --foreground -k 30 "$build_timeout" \
        nice -n 10 cargo "$subcommand" --manifest-path "$manifest" "$@"
else
    timeout --foreground -k 30 "$build_timeout" \
        nice -n 10 "$@"
fi
rc=$?
oom_kills="$(awk '/^oom_kill / { print $2 }' "$cg/memory.events" 2>/dev/null || printf 0)"
peak="$(cat "$cg/memory.peak" 2>/dev/null || printf 0)"
temp_report="${report}.child.$$"
printf 'rc=%s\noom_kills=%s\npeak_bytes=%s\nworkload_cg=%s\n' \
    "$rc" "${oom_kills:-0}" "${peak:-0}" "$workload_cg" > "$temp_report"
mv -f "$temp_report" "$report"
exit "$rc"
