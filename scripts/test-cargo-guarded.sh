#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
GUARD="$SCRIPT_DIR/cargo-guarded.sh"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT
mkdir -p "$TMP/bin" "$TMP/runtime"

cat > "$TMP/bin/systemd-run" <<'MOCK'
#!/usr/bin/env bash
set -u
unit=""
slice=""
args=("$@")
while [ "$#" -gt 0 ]; do
    case "$1" in
        --unit=*) unit="${1#--unit=}"; shift ;;
        --slice=*) slice="${1#--slice=}"; shift ;;
        -p) printf 'property=%s\n' "$2" >> "$MOCK_SYSTEMD_RUN_LOG"; shift 2 ;;
        --property=*) printf 'property=%s\n' "${1#--property=}" >> "$MOCK_SYSTEMD_RUN_LOG"; shift ;;
        --) shift; break ;;
        *) printf 'option=%s\n' "$1" >> "$MOCK_SYSTEMD_RUN_LOG"; shift ;;
    esac
done
printf 'unit=%s slice=%s\n' "$unit" "$slice" >> "$MOCK_SYSTEMD_RUN_LOG"
case "$unit" in
    *_anchor.service)
        printf '%s\n' "$slice" > "$MOCK_OWNED_SLICE_FILE"
        exit 0
        ;;
esac
printf '%s\n' "$$" > "$MOCK_ACTIVE_SCOPE_PID_FILE"
exec "$@"
MOCK

cat > "$TMP/bin/systemctl" <<'MOCK'
#!/usr/bin/env bash
set -u
command="${2:-}"
if [ "$command" = "set-property" ]; then
    printf 'set-property:%s\n' "$*" >> "$MOCK_SYSTEMCTL_LOG"
    exit "${MOCK_SET_PROPERTY_RC:-0}"
fi
if [ "$command" = "kill" ]; then
    printf 'kill:%s\n' "$*" >> "$MOCK_SYSTEMCTL_LOG"
    for file in "$MOCK_ACTIVE_SCOPE_PID_FILE" "$MOCK_EXEC_PID_FILE" "$MOCK_EXEC_CHILD_PID_FILE"; do
        if [ -s "$file" ]; then kill -KILL "$(<"$file")" 2>/dev/null || true; fi
    done
    exit 0
fi
if [ "$command" = "stop" ]; then
    printf 'stop:%s\n' "$*" >> "$MOCK_SYSTEMCTL_LOG"
    [ "${MOCK_CLEANUP_FAIL:-0}" = "1" ] && exit 1
    exit 0
fi
if [ "$command" = "reset-failed" ]; then
    exit 0
fi
if [ "$command" = "show" ]; then
    property=""
    unit="${!#}"
    previous=""
    for arg in "$@"; do
        if [ "$previous" = "-p" ]; then property="$arg"; break; fi
        previous="$arg"
    done
    owned=""
    [ -s "$MOCK_OWNED_SLICE_FILE" ] && owned="$(<"$MOCK_OWNED_SLICE_FILE")"
    case "$property" in
        Slice)
            if [ "$unit" = "$owned" ]; then printf 'app.slice\n'
            elif [[ "$unit" == retakeforgeB4_*_workload.scope ]]; then printf '%s\n' "$owned"
            fi
            ;;
        ControlGroup)
            if [ "$unit" = "$owned" ]; then printf '/user.slice/user-1000.slice/user@1000.service/app.slice/%s\n' "$owned"
            else printf '/mock/%s\n' "$unit"
            fi
            ;;
        MemoryMax) printf '10737418240\n' ;;
        MemorySwapMax) printf '0\n' ;;
        TasksMax) printf '1024\n' ;;
        CPUQuotaPerSecUSec) printf '2s\n' ;;
        Result) printf '%s\n' "${MOCK_UNIT_RESULT:-success}" ;;
        MemoryPeak) printf '0\n' ;;
        ActiveState)
            if [ "${MOCK_CLEANUP_FAIL:-0}" = "1" ]; then printf 'active\n'; else printf 'inactive\n'; fi
            ;;
    esac
    exit 0
fi
exit 0
MOCK

cat > "$TMP/bin/cargo" <<'MOCK'
#!/usr/bin/env bash
printf '%s\n' "$@" > "$MOCK_CARGO_ARGS"
exit "${MOCK_CARGO_RC:-0}"
MOCK

cat > "$TMP/bin/cut" <<'MOCK'
#!/usr/bin/env bash
if [ "${!#}" = "/proc/self/cgroup" ]; then
    if [ -n "${RF_GUARD_OWNED_SLICE_CGROUP:-}" ]; then
        printf '%s/mock-workload.scope\n' "$RF_GUARD_OWNED_SLICE_CGROUP"
    else
        printf '/mock/default-cargo.scope\n'
    fi
else
    exec /usr/bin/cut "$@"
fi
MOCK

cat > "$TMP/bin/awk" <<'MOCK'
#!/usr/bin/env bash
set -u
last="${!#}"
if [ -n "${MOCK_OOM_SEQUENCE_FILE:-}" ] && [[ "$last" == */memory.events ]]; then
    count=0
    [ ! -s "$MOCK_OOM_SEQUENCE_FILE" ] || count="$(<"$MOCK_OOM_SEQUENCE_FILE")"
    count=$(( count + 1 ))
    printf '%s\n' "$count" > "$MOCK_OOM_SEQUENCE_FILE"
    case "$count" in
        1|2) printf '5\n' ;;
        *) printf '6\n' ;;
    esac
    exit 0
fi
exec /usr/bin/awk "$@"
MOCK

cat > "$TMP/bin/mv" <<'MOCK'
#!/usr/bin/env bash
set -u
/usr/bin/mv "$@"
if [ "${MOCK_INVALID_REPORT:-0}" = "1" ]; then
    destination="${!#}"
    case "$destination" in
        */cargo-guard-report.*)
            printf 'rc=not-a-number\noom_kills=0\npeak_bytes=0\nworkload_cg=/malformed\n' > "$destination"
            ;;
    esac
fi
MOCK

cat > "$TMP/exec-fixture.sh" <<'FIXTURE'
#!/usr/bin/env bash
set -u
printf '%s\n' "$@" > "$MOCK_EXEC_ARGS"
printf '%s\n' "${CARGO_BUILD_JOBS:-}" > "$MOCK_EXEC_JOBS"
printf '%s\n' "${RF_GUARD_OWNED_SLICE:-}" > "$MOCK_EXEC_SLICE"
printf '%s\n' "${RF_GUARD_OWNED_SLICE_CGROUP:-}" > "$MOCK_EXEC_SLICE_CGROUP"
printf '%s\n' "$BASHPID" > "$MOCK_EXEC_PID_FILE"
if [ "${MOCK_EXEC_WAIT:-0}" = "1" ]; then
    sleep 300 &
    child=$!
    printf '%s\n' "$child" > "$MOCK_EXEC_CHILD_PID_FILE"
    printf 'ready\n' > "$MOCK_EXEC_READY"
    wait "$child"
fi
exit "${MOCK_EXEC_RC:-0}"
FIXTURE
chmod +x "$TMP/bin/systemd-run" "$TMP/bin/systemctl" "$TMP/bin/cargo" "$TMP/bin/cut" \
    "$TMP/bin/awk" "$TMP/bin/mv" "$TMP/exec-fixture.sh"

export PATH="$TMP/bin:/usr/bin:/bin"
export XDG_RUNTIME_DIR="$TMP/runtime"
export MOCK_SYSTEMD_RUN_LOG="$TMP/systemd-run.log"
export MOCK_SYSTEMCTL_LOG="$TMP/systemctl.log"
export MOCK_OWNED_SLICE_FILE="$TMP/owned-slice"
export MOCK_ACTIVE_SCOPE_PID_FILE="$TMP/active-scope-pid"
export MOCK_CARGO_ARGS="$TMP/cargo.args"
export MOCK_EXEC_ARGS="$TMP/exec.args"
export MOCK_EXEC_JOBS="$TMP/exec.jobs"
export MOCK_EXEC_SLICE="$TMP/exec.slice"
export MOCK_EXEC_SLICE_CGROUP="$TMP/exec.slice-cgroup"
export MOCK_EXEC_PID_FILE="$TMP/exec.pid"
export MOCK_EXEC_CHILD_PID_FILE="$TMP/exec-child.pid"
export MOCK_EXEC_READY="$TMP/exec.ready"
function [() {
    if [[ -n "${MOCK_OOM_SEQUENCE_FILE:-}" && "$#" -eq 3 && "$1" = "-r" && "$2" == /sys/fs/cgroup*/memory.events ]]; then
        return 0
    fi
    builtin [ "$@"
}
export -f '['
export MEM_MIN=0
export LOCK_WAIT=0
export BUILD_TIMEOUT=10
export JOBS=2

reset_mock_state() {
    rm -f "$MOCK_SYSTEMD_RUN_LOG" "$MOCK_SYSTEMCTL_LOG" "$MOCK_OWNED_SLICE_FILE" \
        "$MOCK_ACTIVE_SCOPE_PID_FILE" "$MOCK_CARGO_ARGS" "$MOCK_EXEC_ARGS" \
        "$MOCK_EXEC_JOBS" "$MOCK_EXEC_SLICE" "$MOCK_EXEC_SLICE_CGROUP" \
        "$MOCK_EXEC_PID_FILE" "$MOCK_EXEC_CHILD_PID_FILE" "$MOCK_EXEC_READY" \
        "$TMP/oom-sequence"
}
run_expect() {
    expected="$1"
    shift
    set +e
    "$@" > "$TMP/stdout" 2> "$TMP/stderr"
    actual=$?
    set -e
    if [ "$actual" -ne "$expected" ]; then
        printf 'expected exit %s, got %s for:' "$expected" "$actual" >&2
        printf ' %q' "$@" >&2
        printf '\n--- stderr ---\n' >&2
        /usr/bin/tee /dev/stderr < "$TMP/stderr" >/dev/null
        exit 1
    fi
}

# Existing Cargo API, scope limits, and argv order remain unchanged.
reset_mock_state
run_expect 0 "$GUARD" check --all-targets --features native-transcription
printf '%s\n' check --manifest-path "$REPO_DIR/src-tauri/Cargo.toml" --all-targets --features native-transcription > "$TMP/cargo.expected"
cmp "$TMP/cargo.expected" "$MOCK_CARGO_ARGS"
/usr/bin/grep -q '^property=MemoryMax=10G$' "$MOCK_SYSTEMD_RUN_LOG"
/usr/bin/grep -q '^property=MemorySwapMax=0$' "$MOCK_SYSTEMD_RUN_LOG"
if [ -e "$MOCK_OWNED_SLICE_FILE" ] || /usr/bin/grep -q 'set-property:' "$MOCK_SYSTEMCTL_LOG" 2>/dev/null; then
    printf 'default Cargo path created an exec slice\n' >&2
    exit 1
fi

# Exec mode creates one direct app.slice child, verifies aggregate limits, and preserves argv.
reset_mock_state
run_expect 0 "$GUARD" --exec "$TMP/exec-fixture.sh" "alpha beta" --flag
owned="$(<"$MOCK_OWNED_SLICE_FILE")"
[[ "$owned" =~ ^app-retakeforgeB4_[0-9]{8}T[0-9]{6}Z_[0-9]+\.slice$ ]]
printf '%s\n' "alpha beta" --flag > "$TMP/exec.expected"
cmp "$TMP/exec.expected" "$MOCK_EXEC_ARGS"
printf '2\n' > "$TMP/jobs.expected"
cmp "$TMP/jobs.expected" "$MOCK_EXEC_JOBS"
printf '%s\n' "$owned" > "$TMP/slice.expected"
cmp "$TMP/slice.expected" "$MOCK_EXEC_SLICE"
/usr/bin/grep -q "^/user.slice/.*/app.slice/$owned$" "$MOCK_EXEC_SLICE_CGROUP"
/usr/bin/grep -q "MemoryMax=10G MemorySwapMax=0 TasksMax=1024 CPUQuota=200%" "$MOCK_SYSTEMCTL_LOG"
/usr/bin/grep -q "unit=.*_workload slice=$owned" "$MOCK_SYSTEMD_RUN_LOG"
if /usr/bin/grep -q 'Delegate=yes' "$MOCK_SYSTEMD_RUN_LOG"; then
    printf 'runtime-owned slice path unexpectedly used Delegate=yes\n' >&2
    exit 1
fi
if /usr/bin/grep -q -- '--manifest-path' "$MOCK_EXEC_ARGS"; then
    printf 'exec path received Cargo manifest injection\n' >&2
    exit 1
fi

# Child status, timeout, and OOM classifications remain exact.
reset_mock_state
MOCK_EXEC_RC=17 run_expect 17 "$GUARD" --exec "$TMP/exec-fixture.sh" failure
reset_mock_state
MOCK_EXEC_RC=124 run_expect 124 "$GUARD" --exec "$TMP/exec-fixture.sh" timeout
reset_mock_state
MOCK_CARGO_RC=1 MOCK_UNIT_RESULT=oom-kill run_expect 137 "$GUARD" check

# A newer live aggregate OOM count wins over an older child report. The mocked
# sequence is baseline=5, child-report=5, parent-live=6; child exit 0 must be 137.
reset_mock_state
export MOCK_OOM_SEQUENCE_FILE="$TMP/oom-sequence"
run_expect 137 "$GUARD" --exec "$TMP/exec-fixture.sh" parent-oom-newer
unset MOCK_OOM_SEQUENCE_FILE

# A malformed child report is never treated as successful evidence.
reset_mock_state
export MOCK_INVALID_REPORT=1
run_expect 70 "$GUARD" --exec "$TMP/exec-fixture.sh" invalid-report
unset MOCK_INVALID_REPORT

# Raw success becomes setup/cleanup uncertainty when owned-unit cleanup cannot be proven.
reset_mock_state
MOCK_CLEANUP_FAIL=1 run_expect 70 "$GUARD" --exec "$TMP/exec-fixture.sh" cleanup-failure

# Interface and admission errors happen before workload-unit creation.
reset_mock_state
run_expect 64 "$GUARD" --exec
run_expect 64 "$GUARD" --exec relative-script
reset_mock_state
MEM_MIN=999G run_expect 75 "$GUARD" check
[ ! -e "$MOCK_SYSTEMD_RUN_LOG" ]

# Controlled TERM returns 143, kills the mocked whole owned unit, reaps children,
# removes reports, and releases the global lock for the next invocation.
reset_mock_state
MOCK_EXEC_WAIT=1 "$GUARD" --exec "$TMP/exec-fixture.sh" interrupt > "$TMP/interrupt.stdout" 2> "$TMP/interrupt.stderr" &
guard_pid=$!
for _ in $(seq 1 100); do [ -s "$MOCK_EXEC_READY" ] && break; sleep 0.02; done
[ -s "$MOCK_EXEC_READY" ]
kill -TERM "$guard_pid"
set +e
wait "$guard_pid"
interrupt_rc=$?
set -e
[ "$interrupt_rc" -eq 143 ]
for file in "$MOCK_ACTIVE_SCOPE_PID_FILE" "$MOCK_EXEC_PID_FILE" "$MOCK_EXEC_CHILD_PID_FILE"; do
    if [ -s "$file" ]; then ! kill -0 "$(<"$file")" 2>/dev/null; fi
done
if find "$TMP/runtime" -maxdepth 1 -name 'cargo-guard-report.*' -print -quit | /usr/bin/grep -q .; then
    printf 'guard report survived controlled interrupt\n' >&2
    exit 1
fi
reset_mock_state
run_expect 0 "$GUARD" --exec "$TMP/exec-fixture.sh" lock-released

printf 'cargo-guarded focused tests: PASS\n'
