#!/usr/bin/env bash
# cargo-guarded.sh: run one Cargo command or one explicit external script under
# bounded memory/CPU/PSI supervision so a runaway build cannot take down the
# desktop.
#
#   scripts/cargo-guarded.sh check
#   scripts/cargo-guarded.sh test --lib timeaxis
#   scripts/cargo-guarded.sh build --release
#   scripts/cargo-guarded.sh --exec /absolute/path/to/script [args...]
#
# Default Cargo commands retain the original capped transient-scope path.
# External scripts receive a unique transient slice below app.slice. The slice
# is capped and read back before the workload starts, allowing rootless Podman
# to create systemd-managed sibling scopes that remain under one aggregate cap.
#
# Exit codes: 0 ok · 64 invalid invocation · 69 missing prerequisite ·
# 70 setup/cleanup uncertainty · 75 refused (lock or low memory) ·
# 137 memory/PSI kill · 124 timeout · otherwise the child command's status.

set -u

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
MANIFEST="$REPO_DIR/src-tauri/Cargo.toml"
CHILD_RUNNER="$SCRIPT_DIR/cargo-guarded-child.sh"
LOCK_FILE="${XDG_RUNTIME_DIR:-/tmp}/retakeforge-cargo-guard.lock"
LOG_DIR="$REPO_DIR/logs"
LOG_FILE="$LOG_DIR/cargo-guard.log"

MEM_MAX="${MEM_MAX:-10G}"
MEM_MIN="${MEM_MIN:-8G}"
STALL_LIMIT="${STALL_LIMIT:-40}"
STALL_STRIKES="${STALL_STRIKES:-3}"
JOBS="${JOBS:-4}"
BUILD_TIMEOUT="${BUILD_TIMEOUT:-1800}"
LOCK_WAIT="${LOCK_WAIT:-1200}"
EXEC_TASKS_MAX=1024
EXEC_CPU_QUOTA="200%"
CLEANUP_WAIT_STEPS=50

usage() {
    printf 'usage: %s <cargo subcommand and args>\n       %s --exec /absolute/path/to/script [args...]\n' "$0" "$0" >&2
}

if [ "$#" -eq 0 ]; then
    usage
    exit 64
fi

command_mode="cargo"
command_argv=("$@")
if [ "$1" = "--exec" ]; then
    command_mode="exec"
    shift
    if [ "$#" -eq 0 ]; then
        printf 'cargo-guarded: --exec requires an absolute executable script path\n' >&2
        usage
        exit 64
    fi
    script_path="$1"
    case "$script_path" in
        /*) ;;
        *)
            printf 'cargo-guarded: --exec script path must be absolute: %s\n' "$script_path" >&2
            exit 64
            ;;
    esac
    if [ ! -f "$script_path" ] || [ ! -x "$script_path" ]; then
        printf 'cargo-guarded: --exec script must be a regular executable file: %s\n' "$script_path" >&2
        exit 64
    fi
    IFS= read -r first_line < "$script_path" || first_line=""
    case "$first_line" in
        '#!'*) ;;
        *)
            printf 'cargo-guarded: --exec file must begin with a shebang: %s\n' "$script_path" >&2
            exit 64
            ;;
    esac
    command_argv=("$@")
fi
printf -v command_display '%q ' "${command_argv[@]}"
command_display="${command_display% }"

mkdir -p "$LOG_DIR" 2>/dev/null || true
log() {
    printf '%s %s\n' "$(date -Is)" "$*" | tee -a "$LOG_FILE" >&2
}

gib_number() {
    local value="${1%%[Gg]*}"
    case "$value" in
        ''|*[!0-9]*) return 1 ;;
        *) printf '%s\n' "$value" ;;
    esac
}
gib_to_kib() {
    local value
    value="$(gib_number "$1")" || return 1
    printf '%s\n' $(( value * 1024 * 1024 ))
}
gib_to_bytes() {
    local value
    value="$(gib_number "$1")" || return 1
    printf '%s\n' $(( value * 1024 * 1024 * 1024 ))
}
mem_available_kib() {
    awk '/^MemAvailable:/ { print $2 }' /proc/meminfo
}
show_value() {
    systemctl --user show -p "$1" --value "$2" 2>/dev/null
}
unit_inactive() {
    local state
    state="$(show_value ActiveState "$1")"
    case "$state" in
        ''|inactive|failed) return 0 ;;
        *) return 1 ;;
    esac
}
cgroup_populated() {
    local cg_path="$1"
    [ -n "$cg_path" ] || return 1
    [ -r "/sys/fs/cgroup${cg_path}/cgroup.events" ] || return 1
    awk '/^populated / { print $2 }' "/sys/fs/cgroup${cg_path}/cgroup.events"
}
read_oom_kills() {
    local cg_path="$1"
    if [ -n "$cg_path" ] && [ -r "/sys/fs/cgroup${cg_path}/memory.events" ]; then
        awk '/^oom_kill / { print $2 }' "/sys/fs/cgroup${cg_path}/memory.events"
    else
        printf '0\n'
    fi
}
read_memory_peak() {
    local cg_path="$1"
    local value
    if [ -n "$cg_path" ] && [ -r "/sys/fs/cgroup${cg_path}/memory.peak" ]; then
        IFS= read -r value < "/sys/fs/cgroup${cg_path}/memory.peak"
        printf '%s\n' "$value"
    else
        printf '0\n'
    fi
}

required_tools=(systemd-run systemctl flock timeout nice awk)
if [ "$command_mode" = "cargo" ]; then
    required_tools+=(cargo)
fi
for required in "${required_tools[@]}"; do
    if ! command -v "$required" >/dev/null 2>&1; then
        printf 'cargo-guarded: missing required tool: %s\n' "$required" >&2
        exit 69
    fi
done
if [ ! -f "$CHILD_RUNNER" ] || [ ! -x "$CHILD_RUNNER" ]; then
    printf 'cargo-guarded: missing executable child runner: %s\n' "$CHILD_RUNNER" >&2
    exit 69
fi

exec 9>"$LOCK_FILE"
if ! flock -n 9; then
    log "waiting up to ${LOCK_WAIT}s for another guarded build to finish"
    if ! flock -w "$LOCK_WAIT" 9; then
        log "REFUSED: another guarded build still holds the lock after ${LOCK_WAIT}s"
        exit 75
    fi
fi

# Old build files are never deleted by Cargo. A problem here is no reason not to build.
TRIM_LOCKED=1 "$SCRIPT_DIR/trim-build-output.sh" || log "the build output could not be trimmed"

min_kib="$(gib_to_kib "$MEM_MIN")" || {
    log "REFUSED: invalid MEM_MIN value: $MEM_MIN"
    exit 75
}
avail_kib="$(mem_available_kib)"
if [ "$avail_kib" -lt "$min_kib" ]; then
    log "REFUSED: MemAvailable $(( avail_kib / 1024 )) MiB is below MEM_MIN ${MEM_MIN}. Wait for memory to free up before building."
    exit 75
fi
mem_max_bytes="$(gib_to_bytes "$MEM_MAX")" || {
    log "REFUSED: invalid MEM_MAX value: $MEM_MAX"
    exit 75
}

scope_name="retakeforge-cargo-$$"
workload_unit="$scope_name.scope"
owned_slice=""
anchor_unit=""
monitor_unit="$workload_unit"
monitor_cg=""
oom_baseline=0
report="$(mktemp "${XDG_RUNTIME_DIR:-/tmp}/cargo-guard-report.XXXXXX")"
stall_marker="$report.stall"
scope_pid=""
watchdog_pid=""
cleanup_done=0
cleanup_uncertain=0
force_cleanup=0

wait_pid_bounded() {
    local pid="$1"
    local step
    [ -n "$pid" ] || return 0
    for step in $(seq 1 "$CLEANUP_WAIT_STEPS"); do
        kill -0 "$pid" 2>/dev/null || {
            wait "$pid" 2>/dev/null || true
            return 0
        }
        sleep 0.1
    done
    kill -KILL "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    kill -0 "$pid" 2>/dev/null && return 1
    return 0
}

stop_unit_bounded() {
    local unit="$1"
    [ -n "$unit" ] || return 0
    timeout --foreground -k 1 5 systemctl --user stop "$unit" >/dev/null 2>&1 && return 0
    unit_inactive "$unit"
}

cleanup_resources() {
    [ "$cleanup_done" -eq 0 ] || return 0
    cleanup_done=1

    if [ -n "$watchdog_pid" ]; then
        kill "$watchdog_pid" 2>/dev/null || true
        wait "$watchdog_pid" 2>/dev/null || true
        watchdog_pid=""
    fi

    if [ "$command_mode" = "exec" ] && [ -n "$owned_slice" ]; then
        # Stop first so well-behaved descendants can run their own bounded
        # cleanup; escalate only this unique slice to KILL if it will not stop.
        if ! stop_unit_bounded "$owned_slice"; then
            systemctl --user kill --kill-whom=all --signal=KILL "$owned_slice" >/dev/null 2>&1 || true
            stop_unit_bounded "$owned_slice" || cleanup_uncertain=1
        fi
        stop_unit_bounded "$anchor_unit" || cleanup_uncertain=1
    elif [ -n "$workload_unit" ]; then
        if ! stop_unit_bounded "$workload_unit"; then
            systemctl --user kill --kill-whom=all --signal=KILL "$workload_unit" >/dev/null 2>&1 || true
            stop_unit_bounded "$workload_unit" || cleanup_uncertain=1
        fi
    fi

    wait_pid_bounded "$scope_pid" || cleanup_uncertain=1
    scope_pid=""

    if [ -n "$monitor_cg" ]; then
        populated="$(cgroup_populated "$monitor_cg" 2>/dev/null || printf '0')"
        [ "${populated:-0}" = "0" ] || cleanup_uncertain=1
    fi
    unit_inactive "$workload_unit" || cleanup_uncertain=1
    if [ -n "$owned_slice" ]; then
        unit_inactive "$owned_slice" || cleanup_uncertain=1
        unit_inactive "$anchor_unit" || cleanup_uncertain=1
    fi

    systemctl --user reset-failed "$workload_unit" >/dev/null 2>&1 || true
    [ -z "$anchor_unit" ] || systemctl --user reset-failed "$anchor_unit" >/dev/null 2>&1 || true
    [ -z "$owned_slice" ] || systemctl --user reset-failed "$owned_slice" >/dev/null 2>&1 || true

    rm -f "$report" "$stall_marker" "${report}.child."*
}

finish_with_status() {
    local desired="$1"
    trap - INT TERM EXIT
    cleanup_resources
    if [ "$desired" -eq 0 ] && [ "$cleanup_uncertain" -ne 0 ]; then
        log "failed: cleanup of owned workload units was not proven complete"
        exit 70
    fi
    if [ "$cleanup_uncertain" -ne 0 ]; then
        log "cleanup uncertainty followed child status $desired; preserving the child status"
    fi
    exit "$desired"
}

on_signal() {
    local signal_name="$1"
    local signal_status="$2"
    log "received $signal_name; stopping only this invocation's owned workload units"
    force_cleanup=1
    finish_with_status "$signal_status"
}
on_exit() {
    local status=$?
    force_cleanup=1
    finish_with_status "$status"
}
trap 'on_signal INT 130' INT
trap 'on_signal TERM 143' TERM
trap on_exit EXIT

setup_exec_slice() {
    local stamp stem actual_parent actual_cg actual_memory actual_swap actual_tasks actual_cpu
    stamp="$(date -u +%Y%m%dT%H%M%SZ)"
    stem="retakeforgeB4_${stamp}_$$"
    owned_slice="app-${stem}.slice"
    anchor_unit="${stem}_anchor.service"
    scope_name="${stem}_workload"
    workload_unit="$scope_name.scope"
    monitor_unit="$owned_slice"

    if ! systemd-run --user --quiet --unit="$anchor_unit" --slice="$owned_slice" --property=Type=exec -- /usr/bin/sleep infinity 9>&-; then
        log "failed: could not create owned transient slice anchor $anchor_unit"
        return 1
    fi
    if ! systemctl --user set-property --runtime "$owned_slice" \
        "MemoryMax=$MEM_MAX" "MemorySwapMax=0" \
        "TasksMax=$EXEC_TASKS_MAX" "CPUQuota=$EXEC_CPU_QUOTA"; then
        log "failed: could not apply aggregate limits to $owned_slice"
        return 1
    fi

    actual_parent="$(show_value Slice "$owned_slice")"
    actual_cg="$(show_value ControlGroup "$owned_slice")"
    actual_memory="$(show_value MemoryMax "$owned_slice")"
    actual_swap="$(show_value MemorySwapMax "$owned_slice")"
    actual_tasks="$(show_value TasksMax "$owned_slice")"
    actual_cpu="$(show_value CPUQuotaPerSecUSec "$owned_slice")"
    if [ "$actual_parent" != "app.slice" ] \
        || [ "$actual_memory" != "$mem_max_bytes" ] \
        || [ "$actual_swap" != "0" ] \
        || [ "$actual_tasks" != "$EXEC_TASKS_MAX" ]; then
        log "failed: owned slice property read-back mismatch (parent=$actual_parent memory=$actual_memory swap=$actual_swap tasks=$actual_tasks cpu=$actual_cpu)"
        return 1
    fi
    case "$actual_cpu" in
        2s|2000000us) ;;
        *)
            log "failed: owned slice CPUQuota read-back mismatch: $actual_cpu"
            return 1
            ;;
    esac
    case "$actual_cg" in
        */app.slice/"$owned_slice") ;;
        *)
            log "failed: owned slice is not a direct cgroup child of app.slice: $actual_cg"
            return 1
            ;;
    esac
    monitor_cg="$actual_cg"
    oom_baseline="$(read_oom_kills "$monitor_cg")"
    export RF_GUARD_OWNED_SLICE="$owned_slice"
    export RF_GUARD_OWNED_SLICE_CGROUP="$monitor_cg"
    return 0
}

if [ "$command_mode" = "exec" ]; then
    if ! setup_exec_slice; then
        force_cleanup=1
        finish_with_status 70
    fi
fi

log "start: ${command_mode} ${command_display} (MemoryMax=$MEM_MAX jobs=$JOBS timeout=${BUILD_TIMEOUT}s stall>${STALL_LIMIT}%x${STALL_STRIKES} avail=$(( avail_kib / 1024 ))MiB${owned_slice:+ slice=$owned_slice})"

# The watchdog remains in the caller's app.slice cgroup. It monitors the Cargo
# scope for the legacy path and the aggregate owned slice for --exec.
(
    exec 9>&-
    cg_path="$monitor_cg"
    if [ -z "$cg_path" ]; then
        for _ in $(seq 1 150); do
            cg_path="$(show_value ControlGroup "$workload_unit")"
            [ -n "$cg_path" ] && break
            sleep 0.2
        done
    fi
    [ -n "$cg_path" ] || exit 0
    pressure="/sys/fs/cgroup$cg_path/memory.pressure"
    strikes=0
    while [ -r "$pressure" ]; do
        full10="$(awk '/^full/ { for (i = 1; i <= NF; i++) if ($i ~ /^avg10=/) { sub("avg10=", "", $i); print int($i) } }' "$pressure" 2>/dev/null)"
        if [ "${full10:-0}" -ge "$STALL_LIMIT" ]; then
            strikes=$(( strikes + 1 ))
        else
            strikes=0
        fi
        if [ "$strikes" -ge "$STALL_STRIKES" ]; then
            printf 'full_avg10=%s\n' "$full10" > "$stall_marker"
            systemctl --user kill --kill-whom=all --signal=KILL "$monitor_unit" >/dev/null 2>&1
            exit 0
        fi
        sleep 2
    done
) &
watchdog_pid=$!

scope_properties=(-p "CPUWeight=50" -p "IOWeight=50")
run_slice_args=()
if [ "$command_mode" = "cargo" ]; then
    scope_properties=(-p "MemoryMax=$MEM_MAX" -p "MemorySwapMax=0" -p "CPUWeight=50" -p "IOWeight=50")
else
    run_slice_args=(--slice="$owned_slice")
fi

systemd-run --user --scope --quiet \
    --unit="$scope_name" \
    "${run_slice_args[@]}" \
    "${scope_properties[@]}" \
    -- "$CHILD_RUNNER" "$command_mode" "$report" "$MANIFEST" "$JOBS" \
    "$BUILD_TIMEOUT" "$monitor_cg" "$monitor_cg" "${command_argv[@]}" 9>&- &
scope_pid=$!

wait "$scope_pid"
status=$?
scope_pid=""
kill "$watchdog_pid" 2>/dev/null || true
wait "$watchdog_pid" 2>/dev/null || true
watchdog_pid=""

unit_result="$(show_value Result "$workload_unit")"
unit_peak="$(show_value MemoryPeak "$monitor_unit")"
rc=""
workload_cg=""
report_oom_kills=""
report_peak_bytes=""
report_invalid=0
live_oom_kills="$(read_oom_kills "$monitor_cg")"
peak_bytes="$(read_memory_peak "$monitor_cg")"
case "$live_oom_kills" in ''|*[!0-9]*) live_oom_kills=0 ;; esac
oom_kills="$live_oom_kills"
if [ -r "$report" ]; then
    while IFS='=' read -r key value; do
        case "$key" in
            rc|oom_kills|peak_bytes)
                case "$value" in
                    ''|*[!0-9]*) report_invalid=1 ;;
                    *)
                        case "$key" in
                            rc) rc="$value" ;;
                            oom_kills) report_oom_kills="$value" ;;
                            peak_bytes) report_peak_bytes="$value" ;;
                        esac
                        ;;
                esac
                ;;
            workload_cg)
                [ -n "$value" ] || report_invalid=1
                workload_cg="$value"
                ;;
            '') report_invalid=1 ;;
            *) report_invalid=1 ;;
        esac
    done < "$report"
else
    report_invalid=1
fi
if [ -z "$rc" ] || [ -z "$report_oom_kills" ] || [ -z "$report_peak_bytes" ] \
    || [ -z "$workload_cg" ] || [ "$rc" -ne "$status" ]; then
    report_invalid=1
fi
if [ -n "$report_oom_kills" ] && [ "$report_oom_kills" -gt "$oom_kills" ]; then
    oom_kills="$report_oom_kills"
fi
if [ -n "$report_peak_bytes" ] && [ "$report_peak_bytes" -gt "$peak_bytes" ]; then
    peak_bytes="$report_peak_bytes"
fi
if [ "$command_mode" = "exec" ]; then
    case "$workload_cg" in
        "$monitor_cg"/*) ;;
        *)
            log "failed: workload scope cgroup escaped owned slice (expected-prefix=$monitor_cg actual=$workload_cg)"
            force_cleanup=1
            finish_with_status 70
            ;;
    esac
fi
case "$peak_bytes" in ''|*[!0-9]*) peak_bytes=0; report_invalid=1 ;; esac
case "$unit_peak" in
    ''|*[!0-9]*) ;;
    *) if [ "$unit_peak" -gt "$peak_bytes" ]; then peak_bytes="$unit_peak"; fi ;;
esac
oom_delta=0
if [ "$oom_kills" -ge "$oom_baseline" ]; then
    oom_delta=$(( oom_kills - oom_baseline ))
fi
peak_mib=$(( ${peak_bytes:-0} / 1024 / 1024 ))

final_status="$status"
if [ -r "$stall_marker" ]; then
    stall_detail="$(<"$stall_marker")"
    log "MEMORY KILL (thrash): aggregate cgroup stalled (${stall_detail}, cap $MEM_MAX, peak ${peak_mib} MiB)."
    final_status=137
    force_cleanup=1
elif [ "$unit_result" = "oom-kill" ] || [ "$oom_delta" -gt 0 ]; then
    log "MEMORY KILL: oom_kill delta $oom_delta at aggregate cap $MEM_MAX (peak ${peak_mib} MiB, workload result ${unit_result:-n/a})."
    final_status=137
    force_cleanup=1
elif [ "$report_invalid" -ne 0 ]; then
    log "failed: child metrics report was missing, malformed, or inconsistent with exit status $status"
    final_status=70
    force_cleanup=1
elif [ "$status" -eq 124 ]; then
    log "TIMEOUT: command exceeded ${BUILD_TIMEOUT}s (peak ${peak_mib} MiB)."
    final_status=124
    force_cleanup=1
elif [ "$status" -eq 0 ]; then
    log "ok: ${command_mode} ${command_display} (peak ${peak_mib} MiB)"
else
    log "failed: ${command_mode} ${command_display} exited $status (peak ${peak_mib} MiB, no memory kill)"
fi
finish_with_status "$final_status"
