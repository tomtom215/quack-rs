#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Require compile and runtime evidence from a clean, verbose Linux build."""

from collections import Counter
from pathlib import Path
import json
import re
import shlex
import subprocess
import sys

log, messages = map(Path, sys.argv[1:])
artifacts = (json.loads(line) for line in messages.read_text().splitlines())
binary, = (Path(item["executable"]) for item in artifacts
           if item["reason"] == "compiler-artifact" and item["target"]["name"] == "ffi_roundtrip"
           and item.get("executable"))
rust = {"quack_rs", "quack_rs_tools", "ffi_roundtrip"}
native = Counter()
for line in log.read_text(errors="replace").splitlines():
    if "Running `" in line and " -Zsanitizer=address " in line:
        for name in tuple(rust):
            if f" --crate-name {name} " in line:
                print(f"rustc --crate-name {name} -Zsanitizer=address")
                rust.remove(name)
    if not line.startswith(("[libduckdb-sys ", "[quack-rs-tools ")) or "] running: " not in line:
        continue
    command = shlex.split(line.split("] running: ", 1)[1])
    if "-c" not in command or "-o" not in command:
        continue
    source = Path(command[command.index("-c") + 1])
    if source.name == "quack_rs_api_v1_fill.c":
        unit = "C shim"
    elif line.startswith("[libduckdb-sys ") and source.suffix in (".cpp", ".cc") and "duckdb-sources" in source.parts:
        unit = "DuckDB C++"
    else:
        continue
    if "-fsanitize=address" not in command:
        sys.exit(f"Missing address instrumentation for {source}")
    native[unit] += 1
    if native[unit] == 1:
        print(f"{unit}: {command[0]} -fsanitize=address -c {source.name}")

print(dict(native))
if rust or not native["DuckDB C++"] or not native["C shim"]:
    sys.exit(f"Incomplete compiler evidence, missing Rust targets {sorted(rust)}")

# The linker can discard the public LSan wrapper. Check the implementation
# as well, then prove that leak detection actually runs with lsan_probe.
symbols = subprocess.check_output(["nm", "-C", "--defined-only", binary], text=True)
for names in (("__asan_init",), ("__lsan_do_leak_check", "__lsan::DoLeakCheck()")):
    for name in names:
        if re.search(rf" [Tt] {re.escape(name)}$", symbols, re.M):
            print(f"{binary.name} defines {name}")
            break
    else:
        sys.exit(f"{binary} lacks runtime symbols {names}")
