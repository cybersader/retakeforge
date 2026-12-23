#!/usr/bin/env python3
"""Bounded read-only ELF evidence collection for the Linux ASR sidecar."""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
from pathlib import Path

MAX_TOOL_OUTPUT = 32 * 1024 * 1024
TOOL_TIMEOUT_SECONDS = 20
EXPECTED_NEEDED = sorted(
    [
        "ld-linux-x86-64.so.2",
        "libc.so.6",
        "libgcc_s.so.1",
        "libgomp.so.1",
        "libm.so.6",
        "libstdc++.so.6",
    ]
)


def run_bounded(arguments: list[str]) -> str:
    result = subprocess.run(
        arguments,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        timeout=TOOL_TIMEOUT_SECONDS,
        check=False,
    )
    if len(result.stdout) > MAX_TOOL_OUTPUT or len(result.stderr) > MAX_TOOL_OUTPUT:
        raise RuntimeError(f"tool output exceeded bound: {arguments[0]}")
    if result.returncode != 0:
        diagnostic = result.stderr[:4096].decode("utf-8", "replace")
        raise RuntimeError(f"{arguments[0]} failed ({result.returncode}): {diagnostic}")
    return result.stdout.decode("utf-8", "strict")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("sidecar", type=Path)
    args = parser.parse_args()
    try:
        path = args.sidecar.resolve(strict=True)
        header = run_bounded(["/usr/bin/readelf", "-hW", str(path)])
        dynamic = run_bounded(["/usr/bin/readelf", "-dW", str(path)])
        versions = run_bounded(["/usr/bin/readelf", "--version-info", "-W", str(path)])
        disassembly = run_bounded(["/usr/bin/objdump", "-d", str(path)])

        elf_class = re.search(r"^\s*Class:\s*(.+)$", header, re.MULTILINE)
        machine = re.search(r"^\s*Machine:\s*(.+)$", header, re.MULTILINE)
        elf_type = re.search(r"^\s*Type:\s*(\S+)", header, re.MULTILINE)
        if not elf_class or not machine or not elf_type:
            raise RuntimeError("ELF header identity was incomplete")
        if elf_class.group(1).strip() != "ELF64" or machine.group(1).strip() != "Advanced Micro Devices X86-64":
            raise RuntimeError("ELF is not Linux x86_64 ELF64")

        needed = sorted(re.findall(r"\(NEEDED\).*?\[(.+?)\]", dynamic))
        if needed != EXPECTED_NEEDED:
            raise RuntimeError(f"DT_NEEDED drifted: {needed!r}")
        version_labels = sorted(
            set(re.findall(r"\b(?:GLIBC|GLIBCXX|CXXABI|GOMP|OMP)_\d+(?:\.\d+)+\b", versions))
        )
        if not version_labels:
            raise RuntimeError("ELF symbol-version evidence was empty")

        evidence = {
            "schemaVersion": 1,
            "format": elf_class.group(1).strip(),
            "machine": machine.group(1).strip(),
            "elfType": elf_type.group(1),
            "dtNeeded": needed,
            "requiredSymbolVersions": version_labels,
            "instructionPresence": {
                "ymmOperandLines": len(re.findall(r"%ymm\d+", disassembly)),
                "vpxorMnemonics": len(re.findall(r"\bvpxor\b", disassembly)),
                "vzeroupperMnemonics": len(re.findall(r"\bvzeroupper\b", disassembly)),
                "caveat": "Instruction presence does not establish an unconditional CPU baseline; runtime-dispatched implementations may be present.",
            },
            "releaseBaselineQualified": False,
            "releaseBaselineGate": "Ubuntu 22.04/glibc 2.35 package build, dependency inspection, symbol scan, and launch smoke remain open.",
        }
    except (OSError, RuntimeError, subprocess.SubprocessError, UnicodeError) as error:
        print(f"ELF inspection failed: {error}", file=sys.stderr)
        return 1
    json.dump(evidence, sys.stdout, sort_keys=True, separators=(",", ":"))
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
