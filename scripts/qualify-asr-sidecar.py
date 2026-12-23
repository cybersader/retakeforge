#!/usr/bin/env python3
"""One-attempt native qualification runner for RetakeForge ASR runs A and B."""

from __future__ import annotations

import argparse
import fcntl
import hashlib
import json
import os
import selectors
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path
from typing import BinaryIO

MODEL_BYTES = 668_757_119
MODEL_SHA256 = "4d64e9e96c2792186d072fde0034df0ad670cf680a2f53069052ead827fd600e"
MODEL_ID = "nvidia/parakeet-tdt-0.6b-v3"
MODEL_ARTIFACT = "ggml-parakeet-tdt-0.6b-v3-q8_0.bin"
NOMINAL_BOUNDARY = 638_720
MAX_CONTROL_LINE = 64 * 1024
MAX_RESULT_LINE = 8 * 1024 * 1024
MAX_STDOUT_TOTAL = 16 * 1024 * 1024
MAX_STDERR = 64 * 1024
DEADLINE_SECONDS = 180.0
EXPECTED_CHUNK_POLICY = {
    "id": "parakeet-whole-word-hypothesis-v2",
    "version": 2,
    "maxChunkSamples": "797440",
    "leftContextSamples": "79360",
    "rightContextSamples": "79360",
    "ownedSamples": "638720",
    "tokenGridQuantumSamples": "1280",
    "supportedSubsamplingFactor": 8,
    "ownership": "whole-word-left-prefix-right-suffix",
}


class QualificationFailure(RuntimeError):
    pass


def require(condition: bool, message: str) -> None:
    if not condition:
        raise QualificationFailure(message)


def file_digest(path: Path) -> tuple[int, str]:
    digest = hashlib.sha256()
    size = 0
    with path.open("rb") as stream:
        while True:
            chunk = stream.read(64 * 1024)
            if not chunk:
                break
            size += len(chunk)
            digest.update(chunk)
    return size, digest.hexdigest()


def direct_regular(path: Path, executable: bool = False) -> None:
    metadata = path.lstat()
    require(stat.S_ISREG(metadata.st_mode) and not stat.S_ISLNK(metadata.st_mode), f"unsafe file: {path}")
    if executable:
        require(metadata.st_mode & 0o111 != 0, f"file is not executable: {path}")


def direct_directory(path: Path) -> None:
    metadata = path.lstat()
    require(stat.S_ISDIR(metadata.st_mode) and not stat.S_ISLNK(metadata.st_mode), f"unsafe directory: {path}")


def derive_straddle_fixture(source: Path, trace_path: Path, output: Path) -> dict[str, object]:
    direct_regular(source)
    direct_regular(trace_path)
    with trace_path.open("rb") as stream:
        trace = json.load(stream)
    words = trace["left"]["groupedWords"]["words"]
    candidates = [word for word in words if not word.get("owned", True) and int(word["startSample"]) >= NOMINAL_BOUNDARY]
    require(bool(candidates), "saved native trace has no first right-of-boundary whole word")
    selected = min(candidates, key=lambda word: (int(word["startSample"]), int(word["index"])))
    start = int(selected["startSample"])
    end = int(selected["endSample"])
    midpoint = int(selected["midpointSample"])
    require(start < midpoint < end, "saved native word interval is malformed")
    shift_samples = midpoint - NOMINAL_BOUNDARY
    require(shift_samples > 0 and shift_samples % 160 == 0, "derived shift is not positive hop geometry")

    source_bytes, source_sha256 = file_digest(source)
    require(source_bytes % 2 == 0 and source_bytes > shift_samples * 2, "source PCM cannot be shifted")
    flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(output, flags, 0o600)
    try:
        with source.open("rb") as input_stream, os.fdopen(fd, "wb", closefd=False) as output_stream:
            input_stream.seek(shift_samples * 2)
            while True:
                chunk = input_stream.read(1024 * 1024)
                if not chunk:
                    break
                output_stream.write(chunk)
            output_stream.flush()
            os.fsync(output_stream.fileno())
    finally:
        os.close(fd)
    output_bytes, output_sha256 = file_digest(output)
    require(output_bytes == source_bytes - shift_samples * 2, "derived fixture endpoint differs")
    trace_bytes, trace_sha256 = file_digest(trace_path)
    return {
        "method": "remove-leading-synthetic-silence-by-saved-native-word-midpoint",
        "sourcePcm": {"byteLength": source_bytes, "sha256": source_sha256},
        "savedNativeTrace": {"byteLength": trace_bytes, "sha256": trace_sha256},
        "selectedNativeWord": selected,
        "nominalBoundarySample": str(NOMINAL_BOUNDARY),
        "derivedShiftSamples": str(shift_samples),
        "derivedPcm": {"byteLength": output_bytes, "sha256": output_sha256},
        "fabricatedPaddingSamples": "0",
        "guessedOffset": False,
    }


def duplicate_inheritable(stream: BinaryIO, minimum: int) -> int:
    descriptor = fcntl.fcntl(stream.fileno(), fcntl.F_DUPFD, minimum)
    os.set_inheritable(descriptor, True)
    return descriptor


def rss_kib(pid: int) -> int | None:
    try:
        for line in Path(f"/proc/{pid}/status").read_text(encoding="utf-8").splitlines():
            if line.startswith("VmRSS:"):
                return int(line.split()[1])
    except (OSError, ValueError, IndexError):
        pass
    return None


def cgroup_peak(pid: int) -> dict[str, object] | None:
    try:
        cgroup = Path(f"/proc/{pid}/cgroup").read_text(encoding="utf-8")
        relative = next(line[3:] for line in cgroup.splitlines() if line.startswith("0::"))
        require(".." not in relative.split("/"), "unsafe cgroup path")
        value = (Path("/sys/fs/cgroup") / relative.lstrip("/") / "memory.peak").read_text(encoding="utf-8").strip()
        return {"path": relative, "memoryPeakBytes": value}
    except (OSError, StopIteration, QualificationFailure):
        return None


def validate_words(words: object, sample_count: int) -> list[dict[str, object]]:
    require(isinstance(words, list), "result words are not an array")
    previous_end = 0
    for word in words:
        require(isinstance(word, dict), "word is not an object")
        start = int(word["startSample"])
        end = int(word["endSample"])
        require(previous_end <= start < end <= sample_count, "word intervals are unordered or out of range")
        require(isinstance(word.get("text"), str) and bool(word["text"]), "word text is empty")
        require("confidence" not in word, "uncalibrated confidence was emitted")
        previous_end = end
    return words


def validate_seams(seams: object, sample_count: int) -> list[dict[str, object]]:
    require(isinstance(seams, list), "result seams are not an array")
    for index, seam in enumerate(seams):
        require(seam["policyId"] == EXPECTED_CHUNK_POLICY["id"], "seam policy ID differs")
        require(seam["policyVersion"] == EXPECTED_CHUNK_POLICY["version"], "seam policy version differs")
        require(seam["leftChunkIndex"] == index and seam["rightChunkIndex"] == index + 1, "seam indices differ")
        compatible_start = int(seam["compatibleStart"])
        compatible_end = int(seam["compatibleEnd"])
        selected_cut = int(seam["selectedCut"])
        require(0 <= compatible_start <= selected_cut <= compatible_end <= sample_count, "seam cut is out of range")
        require(seam["selectedLocalHypothesis"] in ("left", "right", "no-words"), "unknown seam hypothesis")
    return seams


def terminate(process: subprocess.Popen[bytes]) -> None:
    if process.poll() is None:
        try:
            os.killpg(process.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        try:
            process.wait(timeout=2)
        except subprocess.TimeoutExpired:
            pass


def run_sidecar(sidecar: Path, stage_manifest: dict[str, object], model_path: Path, pcm_path: Path) -> dict[str, object]:
    direct_regular(sidecar, executable=True)
    direct_regular(model_path)
    direct_regular(pcm_path)
    model_size = model_path.stat().st_size
    require(model_size == MODEL_BYTES, "model byte length differs")
    pcm_size, pcm_sha256 = file_digest(pcm_path)
    require(pcm_size > 0 and pcm_size % 2 == 0, "PCM length is invalid")
    sample_count = pcm_size // 2

    with model_path.open("rb") as model, pcm_path.open("rb") as pcm:
        model_fd = duplicate_inheritable(model, 64)
        pcm_fd = duplicate_inheritable(pcm, 64)
        require(model_fd != pcm_fd, "inherited descriptors alias")
        process = subprocess.Popen(
            [str(sidecar)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            pass_fds=(model_fd, pcm_fd),
            start_new_session=True,
        )
        os.close(model_fd)
        os.close(pcm_fd)
        started = time.monotonic()
        selector = selectors.DefaultSelector()
        assert process.stdout is not None and process.stderr is not None and process.stdin is not None
        os.set_blocking(process.stdout.fileno(), False)
        os.set_blocking(process.stderr.fileno(), False)
        selector.register(process.stdout, selectors.EVENT_READ, "stdout")
        selector.register(process.stderr, selectors.EVENT_READ, "stderr")
        stdout_pending = bytearray()
        stdout_total = 0
        stderr = bytearray()
        ready: dict[str, object] | None = None
        terminal: dict[str, object] | None = None
        progress: list[int] = []
        max_rss = 0
        cgroup = None
        request_written_ms = None
        terminal_ms = None
        stdout_eof = False
        stderr_eof = False
        try:
            while True:
                if time.monotonic() - started >= DEADLINE_SECONDS:
                    raise QualificationFailure("native sidecar qualification deadline expired")
                observed_rss = rss_kib(process.pid)
                if observed_rss is not None:
                    max_rss = max(max_rss, observed_rss)
                if cgroup is None:
                    cgroup = cgroup_peak(process.pid)
                for key, _ in selector.select(0.02):
                    stream = key.fileobj
                    chunk = os.read(stream.fileno(), 64 * 1024)
                    if not chunk:
                        selector.unregister(stream)
                        if key.data == "stdout":
                            stdout_eof = True
                        else:
                            stderr_eof = True
                        continue
                    if key.data == "stderr":
                        if len(stderr) < MAX_STDERR:
                            stderr.extend(chunk[: MAX_STDERR - len(stderr)])
                        continue
                    stdout_total += len(chunk)
                    require(stdout_total <= MAX_STDOUT_TOTAL, "sidecar stdout total exceeded bound")
                    stdout_pending.extend(chunk)
                    while b"\n" in stdout_pending:
                        frame, _, remainder = stdout_pending.partition(b"\n")
                        stdout_pending = bytearray(remainder)
                        limit = MAX_CONTROL_LINE if ready is None else MAX_RESULT_LINE
                        require(0 < len(frame) <= limit and not frame.endswith(b"\r"), "non-canonical or oversized JSONL frame")
                        message = json.loads(frame.decode("utf-8"))
                        if ready is None:
                            require(message == stage_manifest["ready"], "inference child Ready differs from staged identity")
                            ready = message
                            request = {
                                "type": "infer",
                                "protocolVersion": 1,
                                "runId": "native-qualification",
                                "model": {
                                    "inheritedFd": model_fd,
                                    "modelId": MODEL_ID,
                                    "artifactName": MODEL_ARTIFACT,
                                    "byteLength": str(MODEL_BYTES),
                                    "sha256": MODEL_SHA256,
                                },
                                "pcm": {
                                    "inheritedFd": pcm_fd,
                                    "sampleCount": str(sample_count),
                                    "sampleRateHz": 16000,
                                    "channels": 1,
                                    "sampleFormat": "s16le",
                                    "sha256": pcm_sha256,
                                },
                                "chunkPolicy": EXPECTED_CHUNK_POLICY,
                            }
                            payload = json.dumps(request, separators=(",", ":")).encode("utf-8") + b"\n"
                            require(len(payload) <= MAX_CONTROL_LINE + 1, "infer frame exceeds control bound")
                            process.stdin.write(payload)
                            process.stdin.flush()
                            process.stdin.close()
                            request_written_ms = int((time.monotonic() - started) * 1000)
                        elif message.get("type") == "progress":
                            require(terminal is None, "progress followed terminal")
                            require(message.get("runId") == "native-qualification", "progress run ID differs")
                            completed = int(message["completedOwnedSamples"])
                            require(not progress or completed >= progress[-1], "progress regressed")
                            require(completed <= sample_count and int(message["totalSamples"]) == sample_count, "progress total differs")
                            progress.append(completed)
                        elif message.get("type") == "result":
                            require(terminal is None, "duplicate terminal")
                            require(message.get("runId") == "native-qualification", "terminal run ID differs")
                            terminal = message
                            terminal_ms = int((time.monotonic() - started) * 1000)
                        else:
                            raise QualificationFailure(f"unexpected sidecar message: {message!r}")
                    require(len(stdout_pending) <= MAX_RESULT_LINE, "unterminated sidecar frame exceeded bound")
                status = process.poll()
                if status is not None and stdout_eof and stderr_eof:
                    break
            require(not stdout_pending, "sidecar stdout ended with a truncated frame")
            require(process.returncode == 0, f"sidecar exit status was {process.returncode}: {stderr.decode('utf-8', 'replace')}")
            require(ready is not None and terminal is not None, "sidecar omitted Ready or terminal")
            require(request_written_ms is not None and terminal_ms is not None, "timing evidence is incomplete")
            return {
                "ready": ready,
                "terminal": terminal,
                "progressOwnedSamples": [str(value) for value in progress],
                "pcm": {"sampleCount": str(sample_count), "byteLength": pcm_size, "sha256": pcm_sha256},
                "runtime": {
                    "elapsedMs": int((time.monotonic() - started) * 1000),
                    "requestWrittenMs": request_written_ms,
                    "terminalObservedMs": terminal_ms,
                    "maximumObservedSidecarRssKiB": max_rss,
                    "cgroup": cgroup,
                    "exitCode": process.returncode,
                    "stdoutEof": stdout_eof,
                    "stderrEof": stderr_eof,
                    "stderr": stderr.decode("utf-8", "replace"),
                },
            }
        finally:
            selector.close()
            terminate(process)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--mode", choices=("A", "B"), required=True)
    parser.add_argument("--sidecar", type=Path, required=True)
    parser.add_argument("--stage-manifest", type=Path, required=True)
    parser.add_argument("--model", type=Path, required=True)
    parser.add_argument("--pcm", type=Path, required=True, help="A fixture, or B source fixture")
    parser.add_argument("--native-trace", type=Path, help="required for B derivation")
    parser.add_argument("--evidence-dir", type=Path, required=True)
    args = parser.parse_args()
    try:
        direct_directory(args.evidence_dir)
        direct_regular(args.stage_manifest)
        with args.stage_manifest.open("rb") as stream:
            stage_manifest = json.load(stream)
        sidecar_bytes, sidecar_sha256 = file_digest(args.sidecar)
        require(stage_manifest.get("stagedSha256") == sidecar_sha256, "stage manifest does not bind current sidecar")
        require(stage_manifest.get("byteLength") == sidecar_bytes, "stage manifest byte length differs")
        require(stage_manifest.get("target") == "x86_64-unknown-linux-gnu", "stage target differs")

        derivation = None
        pcm_path = args.pcm
        if args.mode == "B":
            require(args.native_trace is not None, "B requires a saved native trace")
            pcm_path = args.evidence_dir / "word-straddle-fixture.s16le"
            derivation = derive_straddle_fixture(args.pcm, args.native_trace, pcm_path)

        observation = run_sidecar(args.sidecar, stage_manifest, args.model, pcm_path)
        terminal = observation["terminal"]
        status = terminal.get("status")
        support_proved = False
        safety_refusal = False
        words: list[dict[str, object]] = []
        seams: list[dict[str, object]] = []
        if args.mode == "A":
            require(status == "ok", f"A terminal was not successful: {terminal!r}")
            words = validate_words(terminal.get("words"), int(observation["pcm"]["sampleCount"]))
            seams = validate_seams(terminal.get("seams"), int(observation["pcm"]["sampleCount"]))
            require(bool(words), "A produced no words")
            require(bool(seams), "A did not exercise a chunk seam")
            require(observation["progressOwnedSamples"][-1] == observation["pcm"]["sampleCount"], "A did not preserve the exact final endpoint")
            support_proved = True
        else:
            if status == "error":
                error = terminal.get("error")
                require(isinstance(error, dict) and error.get("code") == "ambiguous-seam", f"B failed for a non-safety reason: {terminal!r}")
                safety_refusal = True
            else:
                require(status == "ok", f"B terminal status is invalid: {status!r}")
                words = validate_words(terminal.get("words"), int(observation["pcm"]["sampleCount"]))
                seams = validate_seams(terminal.get("seams"), int(observation["pcm"]["sampleCount"]))
                straddling = [word for word in words if int(word["startSample"]) < NOMINAL_BOUNDARY < int(word["endSample"])]
                require(bool(straddling), "B succeeded but no whole output word straddled the nominal seam")
                support_proved = True

        evidence = {
            "schemaVersion": 1,
            "nativeRun": args.mode,
            "nativeModelInferenceChildProcesses": 1,
            "sidecar": {
                "byteLength": sidecar_bytes,
                "sha256": sidecar_sha256,
                "target": "x86_64-unknown-linux-gnu",
                "stageManifestSha256": file_digest(args.stage_manifest)[1],
            },
            "model": {"modelId": MODEL_ID, "artifactName": MODEL_ARTIFACT, "byteLength": str(MODEL_BYTES), "sha256": MODEL_SHA256},
            "derivation": derivation,
            "observation": observation,
            "verdict": {
                "supportProved": support_proved,
                "failClosedSafetyRefusal": safety_refusal,
                "recognitionIsGroundTruth": False,
                "acousticSilenceQualified": False,
                "frameAccuracyQualified": False,
                "precisionEditsAuthorized": False,
            },
        }
        output = args.evidence_dir / f"native-run-{args.mode.lower()}.json"
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | getattr(os, "O_NOFOLLOW", 0)
        descriptor = os.open(output, flags, 0o600)
        with os.fdopen(descriptor, "w", encoding="utf-8") as stream:
            json.dump(evidence, stream, indent=2, sort_keys=True)
            stream.write("\n")
            stream.flush()
            os.fsync(stream.fileno())
        print(json.dumps({"evidence": str(output), "verdict": evidence["verdict"]}, separators=(",", ":")))
        return 0
    except (OSError, ValueError, KeyError, TypeError, json.JSONDecodeError, subprocess.SubprocessError, QualificationFailure) as error:
        print(f"native run {args.mode} failed: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
