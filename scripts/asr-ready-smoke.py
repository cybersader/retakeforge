#!/usr/bin/env python3
"""Bounded Ready-only smoke for the staged RetakeForge ASR sidecar."""

from __future__ import annotations

import argparse
import json
import os
import selectors
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path

MAX_READY_BYTES = 64 * 1024
READY_TIMEOUT_SECONDS = 5.0
EXIT_TIMEOUT_SECONDS = 2.0
EXPECTED_READY = {
    "type": "ready",
    "protocolVersion": 1,
    "runtime": {
        "name": "whisper.cpp-libparakeet",
        "version": "1.9.2",
        "revision": "306c88f4d1286aec1bf96e544632897886af5501",
        "sourceTree": "8f71d09d10a51543a6d1b476a88080d2e33a163d",
    },
    "build": {
        "adapterVersion": 3,
        "wordGroupingVersion": 1,
        "chunkPolicyVersion": 2,
        "target": "x86_64-unknown-linux-gnu",
    },
    "limits": {
        "sampleRateHz": 16000,
        "channels": 1,
        "maxChunkSamples": "797440",
        "maxJobSamples": "691200000",
        "maxResultBytes": 8388608,
        "maxNativeTokensPerChunk": 50000,
        "maxRetainedNativeResultSegmentsPerChunk": 1,
        "nativeResultStateScope": "fresh-per-chunk",
    },
}


def fail(message: str) -> "NoReturn":
    raise RuntimeError(message)


def verify_executable(path: Path) -> None:
    metadata = path.lstat()
    if stat.S_ISLNK(metadata.st_mode) or not stat.S_ISREG(metadata.st_mode):
        fail(f"sidecar is not a direct regular file: {path}")
    if metadata.st_mode & 0o111 == 0:
        fail(f"sidecar is not executable: {path}")


def terminate_group(process: subprocess.Popen[bytes]) -> None:
    if process.poll() is not None:
        return
    try:
        os.killpg(process.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass
    process.wait(timeout=EXIT_TIMEOUT_SECONDS)


def read_ready(process: subprocess.Popen[bytes]) -> bytes:
    assert process.stdout is not None
    selector = selectors.DefaultSelector()
    selector.register(process.stdout, selectors.EVENT_READ)
    deadline = time.monotonic() + READY_TIMEOUT_SECONDS
    frame = bytearray()
    try:
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                fail("Ready frame deadline expired")
            if not selector.select(remaining):
                fail("Ready frame deadline expired")
            chunk = os.read(process.stdout.fileno(), 4096)
            if not chunk:
                fail(f"sidecar exited before Ready (status {process.poll()})")
            newline = chunk.find(b"\n")
            if newline >= 0:
                frame.extend(chunk[:newline])
                if chunk[newline + 1 :]:
                    fail("sidecar wrote unexpected stdout after Ready")
                break
            frame.extend(chunk)
            if len(frame) > MAX_READY_BYTES:
                fail("Ready frame exceeded the control-frame bound")
        if not frame or len(frame) > MAX_READY_BYTES or frame.endswith(b"\r"):
            fail("Ready frame is empty, oversized, or non-canonical")
        return bytes(frame)
    finally:
        selector.close()


def smoke(path: Path) -> dict[str, object]:
    verify_executable(path)
    process = subprocess.Popen(
        [os.fspath(path)],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        start_new_session=True,
    )
    try:
        frame = read_ready(process)
        try:
            ready = json.loads(frame.decode("utf-8"))
        except (UnicodeDecodeError, json.JSONDecodeError) as error:
            fail(f"Ready frame is not canonical UTF-8 JSON: {error}")
        if ready != EXPECTED_READY:
            fail(f"Ready identity differs from the pinned contract: {ready!r}")

        assert process.stdin is not None
        process.stdin.close()
        try:
            status = process.wait(timeout=EXIT_TIMEOUT_SECONDS)
        except subprocess.TimeoutExpired:
            fail("sidecar did not exit after Ready-only stdin closure")
        if status != 2:
            fail(f"Ready-only sidecar exit status was {status}, expected 2")

        assert process.stdout is not None
        trailing_stdout = process.stdout.read(MAX_READY_BYTES + 1)
        if trailing_stdout:
            fail("sidecar wrote a second stdout frame during Ready-only smoke")
        assert process.stderr is not None
        stderr = process.stderr.read(64 * 1024 + 1)
        if len(stderr) > 64 * 1024:
            fail("sidecar Ready-only diagnostics exceeded 64 KiB")
        return ready
    finally:
        terminate_group(process)


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("sidecar", type=Path)
    args = parser.parse_args()
    try:
        ready = smoke(args.sidecar.resolve(strict=True))
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        print(f"Ready-only smoke failed: {error}", file=sys.stderr)
        return 1
    json.dump(ready, sys.stdout, sort_keys=True, separators=(",", ":"))
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
