#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Emit changed workspace Rust sources, one literal --file argument per line."""

import re
import subprocess
import sys

# Keep git errors fatal, including a missing merge base. Deleted files have no
# code left to mutate. With --no-renames a move contributes the destination.
paths = subprocess.check_output([
    "git", "diff", "--name-only", "-z", "--no-renames", "--diff-filter=d",
    sys.argv[1] + "...HEAD", "--", "src/", "crates/quack-rs-tools/src/",
])
for path in sorted(paths.split(b"\0")):
    if path.endswith(b".rs"):
        # The workflow transports these as CSV and cargo-mutants reads globs.
        if not re.fullmatch(rb"[a-zA-Z0-9_./-]+", path):
            sys.exit(f"unsupported mutation path {path!r}")
        print(path.decode("ascii"))
