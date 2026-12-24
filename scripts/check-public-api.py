#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check each stable Cargo feature tier without enabling unstable v2 APIs."""

import argparse
import re
import subprocess
import sys

parser = argparse.ArgumentParser()
parser.add_argument("--baseline-rev", help="also enforce patch rules for the requested git comparison")
args = parser.parse_args()

print("::notice::capi-v2-unstable is experimental and outside semver guarantees. "
      "CI compiles and tests it separately. Stable duckdb-2-0 is checked here.", flush=True)
failed = False
for package in ("quack-rs", "quack-rs-tools"):
    # These features are cumulative, but an item can disappear at a lower tier.
    tiers = ["", "duckdb-1-5", "duckdb-1-5-3", "duckdb-1-5-4", "duckdb-2-0"]
    if package == "quack-rs-tools":
        # Both bundled modes expose InMemoryDb through this common gate.
        tiers.append("duckdb-2-0,_duckdb-testing")
    for tier in tiers:
        label = f"{package} ({tier or 'default'})"
        command = ["cargo", "semver-checks", "check-release", "--package", package,
                   "--default-features", "--color", "never"]
        if tier:
            command.extend(["--features", tier])
        if args.baseline_rev:
            command.extend(["--baseline-rev", args.baseline_rev, "--release-type", "patch"])
        print(f"::group::{label}", flush=True)
        result = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        print(result.stdout)
        print("::endgroup::", flush=True)
        if result.returncode:
            print(f"::error::{label} comparison failed. A missing or unbuildable baseline is fatal.")
            failed = True
        elif not args.baseline_rev and "(major change)" in result.stdout:
            print(f"::notice::{label} breaking version bump permits API changes. See the main comparison.")
        elif not re.search(r"Checked\s+\[[^]]*\]\s+[1-9][0-9]* checks", result.stdout):
            print(f"::error::{label} did not report a positive check count")
            failed = True
sys.exit(int(failed))
