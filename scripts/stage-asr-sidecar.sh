#!/usr/bin/env bash
# Verify and atomically stage the guarded Linux ASR sidecar under Tauri's target suffix.
# Successful execution launches exactly two Ready-only sidecars and never runs inference.
set -euo pipefail
umask 077

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
TRIPLE="x86_64-unknown-linux-gnu"
SOURCE="$REPO_DIR/src-tauri/target/release/retakeforge-asr"
DEST_DIR="$REPO_DIR/src-tauri/binaries"
DEST="$DEST_DIR/retakeforge-asr-$TRIPLE"
STAGE_MANIFEST="$DEST.stage.json"
SOURCE_MANIFEST="$REPO_DIR/src-tauri/native/transcription/source-manifest.json"
MODEL_MANIFEST="$REPO_DIR/src-tauri/resources/transcription/models/parakeet-tdt-0.6b-v3-q8_0.json"
READY_SMOKE="$SCRIPT_DIR/asr-ready-smoke.py"
ELF_INSPECT="$SCRIPT_DIR/inspect-asr-elf.py"
KNOWN_PREVIOUS_HASH="1058695071f5281590cba385fe84a1ae1d88962edf4d30f0f3a2517382e71abe"

fail() {
    printf 'sidecar staging refused: %s\n' "$*" >&2
    exit 66
}

[[ ! -L "$SOURCE" && -f "$SOURCE" && -x "$SOURCE" ]] ||
    fail "guarded release source is missing, non-regular, symlinked, or non-executable: $SOURCE"
[[ ! -L "$SOURCE_MANIFEST" && -f "$SOURCE_MANIFEST" ]] || fail "unsafe native source manifest"
[[ ! -L "$MODEL_MANIFEST" && -f "$MODEL_MANIFEST" ]] || fail "unsafe model manifest"
[[ ! -L "$READY_SMOKE" && -f "$READY_SMOKE" ]] || fail "Ready smoke helper is missing or unsafe"
[[ ! -L "$ELF_INSPECT" && -f "$ELF_INSPECT" ]] || fail "ELF inspection helper is missing or unsafe"

if [[ -e "$DEST_DIR" || -L "$DEST_DIR" ]]; then
    [[ ! -L "$DEST_DIR" && -d "$DEST_DIR" ]] || fail "destination directory is not a direct directory"
else
    mkdir -m 0755 "$DEST_DIR"
fi

SOURCE_HASH="$(sha256sum -- "$SOURCE" | cut -d' ' -f1)"
SOURCE_BYTES="$(stat -c '%s' -- "$SOURCE")"
SOURCE_MANIFEST_HASH="$(sha256sum -- "$SOURCE_MANIFEST" | cut -d' ' -f1)"
MODEL_MANIFEST_HASH="$(sha256sum -- "$MODEL_MANIFEST" | cut -d' ' -f1)"
REPLACEMENT_AUTHORIZATION="new-destination"
HAD_DEST=0
HAD_MANIFEST=0

if [[ -e "$DEST" || -L "$DEST" ]]; then
    [[ ! -L "$DEST" && -f "$DEST" ]] || fail "existing destination is not a direct regular file"
    HAD_DEST=1
    EXISTING_HASH="$(sha256sum -- "$DEST" | cut -d' ' -f1)"
    if [[ -e "$STAGE_MANIFEST" || -L "$STAGE_MANIFEST" ]]; then
        [[ ! -L "$STAGE_MANIFEST" && -f "$STAGE_MANIFEST" ]] ||
            fail "existing stage manifest is not a direct regular file"
        python3 - "$STAGE_MANIFEST" "$EXISTING_HASH" "$TRIPLE" <<'PY' ||
import json
import pathlib
import sys
path = pathlib.Path(sys.argv[1])
with path.open("rb") as stream:
    value = json.load(stream)
if value.get("schemaVersion") != 1:
    raise SystemExit("stage manifest schema differs")
if value.get("stagedSha256") != sys.argv[2]:
    raise SystemExit("stage manifest does not authorize the existing destination hash")
if value.get("target") != sys.argv[3]:
    raise SystemExit("stage manifest target differs")
PY
            fail "existing destination is not authorized by its stage manifest"
        HAD_MANIFEST=1
        REPLACEMENT_AUTHORIZATION="matching-stage-manifest"
    elif [[ "$EXISTING_HASH" == "$KNOWN_PREVIOUS_HASH" ]]; then
        REPLACEMENT_AUTHORIZATION="explicitly-verified-legacy-hash"
    else
        fail "existing destination has no matching stage manifest or approved legacy hash"
    fi
fi

TEMP="$(mktemp "$DEST_DIR/.retakeforge-asr.stage.XXXXXX")"
READY_SOURCE="$(mktemp "$DEST_DIR/.retakeforge-asr.ready-source.XXXXXX")"
READY_STAGED="$(mktemp "$DEST_DIR/.retakeforge-asr.ready-staged.XXXXXX")"
ELF_SOURCE="$(mktemp "$DEST_DIR/.retakeforge-asr.elf-source.XXXXXX")"
ELF_STAGED="$(mktemp "$DEST_DIR/.retakeforge-asr.elf-staged.XXXXXX")"
MANIFEST_TEMP="$(mktemp "$DEST_DIR/.retakeforge-asr.manifest.XXXXXX")"
BACKUP=""
MANIFEST_BACKUP=""
STAGE_ACTIVE=0

rollback_and_cleanup() {
    status=$?
    if [[ "$STAGE_ACTIVE" == 1 ]]; then
        if [[ "$HAD_DEST" == 1 && -n "$BACKUP" && -f "$BACKUP" ]]; then
            chmod 0755 "$BACKUP"
            mv -f -- "$BACKUP" "$DEST"
        else
            rm -f -- "$DEST"
        fi
        if [[ "$HAD_MANIFEST" == 1 && -n "$MANIFEST_BACKUP" && -f "$MANIFEST_BACKUP" ]]; then
            chmod 0644 "$MANIFEST_BACKUP"
            mv -f -- "$MANIFEST_BACKUP" "$STAGE_MANIFEST"
        else
            rm -f -- "$STAGE_MANIFEST"
        fi
    fi
    rm -f -- "$TEMP" "$READY_SOURCE" "$READY_STAGED" "$ELF_SOURCE" "$ELF_STAGED" \
        "$MANIFEST_TEMP" ${BACKUP:+"$BACKUP"} ${MANIFEST_BACKUP:+"$MANIFEST_BACKUP"}
    exit "$status"
}
trap rollback_and_cleanup EXIT

# Ready-only launch 1/2: proves feature-on build identity, exact runtime pin, adapter, policy, and target.
python3 "$READY_SMOKE" "$SOURCE" >"$READY_SOURCE"
python3 "$ELF_INSPECT" "$SOURCE" >"$ELF_SOURCE"

cp --reflink=auto --preserve=mode,timestamps -- "$SOURCE" "$TEMP"
chmod 0755 "$TEMP"
[[ "$(sha256sum -- "$TEMP" | cut -d' ' -f1)" == "$SOURCE_HASH" ]] || fail "temporary copy digest differs"

if [[ "$HAD_DEST" == 1 ]]; then
    BACKUP="$(mktemp "$DEST_DIR/.retakeforge-asr.backup.XXXXXX")"
    cp --reflink=auto --preserve=mode,timestamps -- "$DEST" "$BACKUP"
fi
if [[ "$HAD_MANIFEST" == 1 ]]; then
    MANIFEST_BACKUP="$(mktemp "$DEST_DIR/.retakeforge-asr.manifest-backup.XXXXXX")"
    cp --reflink=auto --preserve=mode,timestamps -- "$STAGE_MANIFEST" "$MANIFEST_BACKUP"
fi

STAGE_ACTIVE=1
mv -f -- "$TEMP" "$DEST"

# Ready-only launch 2/2: verifies the exact target-suffixed artifact after atomic replacement.
python3 "$READY_SMOKE" "$DEST" >"$READY_STAGED"
python3 "$ELF_INSPECT" "$DEST" >"$ELF_STAGED"
cmp -s -- "$READY_SOURCE" "$READY_STAGED" || fail "staged Ready identity differs from release source"
cmp -s -- "$ELF_SOURCE" "$ELF_STAGED" || fail "staged ELF evidence differs from release source"
STAGED_HASH="$(sha256sum -- "$DEST" | cut -d' ' -f1)"
[[ "$STAGED_HASH" == "$SOURCE_HASH" ]] || fail "staged digest differs from release source"
[[ "$(stat -c '%a' -- "$DEST")" == "755" ]] || fail "staged mode is not 0755"

python3 - "$MANIFEST_TEMP" "$TRIPLE" "$SOURCE_HASH" "$STAGED_HASH" "$SOURCE_BYTES" \
    "$SOURCE_MANIFEST_HASH" "$MODEL_MANIFEST_HASH" "$REPLACEMENT_AUTHORIZATION" \
    "$READY_STAGED" "$ELF_STAGED" <<'PY'
import datetime
import json
import pathlib
import sys
(
    output,
    target,
    source_hash,
    staged_hash,
    byte_length,
    source_manifest_hash,
    model_manifest_hash,
    replacement_authorization,
    ready_path,
    elf_path,
) = sys.argv[1:]
with pathlib.Path(ready_path).open("rb") as stream:
    ready = json.load(stream)
with pathlib.Path(elf_path).open("rb") as stream:
    elf = json.load(stream)
value = {
    "schemaVersion": 1,
    "target": target,
    "sourceRelativePath": "src-tauri/target/release/retakeforge-asr",
    "destinationRelativePath": f"src-tauri/binaries/retakeforge-asr-{target}",
    "sourceSha256": source_hash,
    "stagedSha256": staged_hash,
    "byteLength": int(byte_length),
    "mode": "0755",
    "nativeSourceManifestSha256": source_manifest_hash,
    "modelManifestSha256": model_manifest_hash,
    "replacementAuthorization": replacement_authorization,
    "readyOnlySmokeProcesses": 2,
    "ready": ready,
    "elf": elf,
    "stagedAtUtc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
}
path = pathlib.Path(output)
path.write_text(json.dumps(value, indent=2, sort_keys=True) + "\n", encoding="utf-8")
PY
chmod 0644 "$MANIFEST_TEMP"
mv -f -- "$MANIFEST_TEMP" "$STAGE_MANIFEST"
STAGE_ACTIVE=0
trap - EXIT
rm -f -- "$READY_SOURCE" "$READY_STAGED" "$ELF_SOURCE" "$ELF_STAGED" \
    ${BACKUP:+"$BACKUP"} ${MANIFEST_BACKUP:+"$MANIFEST_BACKUP"}
printf '%s\n%s\n' "$DEST" "$STAGE_MANIFEST"
