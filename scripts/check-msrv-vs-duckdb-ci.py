#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Check quack-rs's MSRV against the Rust toolchains DuckDB's CI pins.

An extension published to the DuckDB community-extensions repository is built by
`duckdb/extension-ci-tools`'s reusable `_extension_distribution.yml` workflow.
That workflow pins a Rust toolchain per platform — notably an *exact* version for
the WebAssembly job, where a `dtolnay/rust-toolchain@... # 1.86.0` pin means
Cargo refuses any crate declaring a higher `rust-version`.

So quack-rs's MSRV is not just a policy choice: raise it above what that workflow
provides and every downstream extension silently stops being buildable for those
platforms, with no signal in quack-rs's own CI. This script makes that signal
exist.

Exit codes:
    0  every gated pinned toolchain can build quack-rs
    1  a gated pinned toolchain is older than quack-rs's MSRV, or any checked
       workflow answered HTTP 4xx or holds no toolchain pin (it moved or changed
       shape, and this script needs updating)
    2  a workflow could not be fetched (network failure, HTTP 5xx or 429)

By default it checks `main` and the branch the community build uses for the
newest DuckDB release (`DISTRIBUTION_REF`, kept aligned with
`scaffold::DISTRIBUTION_DUCKDB_VERSION`) as hard MSRV gates (`1.97.1`), plus
still-supported legacy DuckDB 1.x branches (`LEGACY_1X_REFS`, currently
`v1.5-variegata`; DuckDB 1.4 reached EOL in November 2026) as informational
compatibility notes: `v1.5-variegata`'s legacy 1.x WebAssembly job still pins
Rust `1.86.0`, which is below quack-rs's `1.88.0` MSRV (required for
`libduckdb-sys` 1.20001.0 / DuckDB 2.0 support) and is reported clearly without
failing the gate. Passing explicit `--ref` flags checks every requested ref as
a hard gate.

Usage:
    python3 scripts/check-msrv-vs-duckdb-ci.py
    python3 scripts/check-msrv-vs-duckdb-ci.py --ref v1.3.2 [--ref main]
"""

from __future__ import annotations

import argparse
import re
import sys
import time
import urllib.error
import urllib.request
from pathlib import Path


def read_with_retry(url: str, timeout: int, attempts: int = 3) -> bytes:
    """The body at `url`. A connection error, a timeout, HTTP 429 or a 5xx is
    retried (after 5 s, then 10 s): none of them says anything about the file,
    and on the weekly schedule one of them would fail the run. Any other HTTP
    error is raised at once, for the caller to classify as before."""
    for attempt in range(1, attempts + 1):
        try:
            with urllib.request.urlopen(url, timeout=timeout) as response:
                return response.read()
        except urllib.error.HTTPError as error:
            if (400 <= error.code < 500 and error.code != 429) or attempt == attempts:
                raise
        except (urllib.error.URLError, OSError):
            if attempt == attempts:
                raise
        time.sleep(5 * attempt)
    raise AssertionError("unreachable")


REPO_ROOT = Path(__file__).resolve().parent.parent
CARGO_TOML = REPO_ROOT / "Cargo.toml"

WORKFLOW_URL = (
    "https://raw.githubusercontent.com/duckdb/extension-ci-tools/"
    "{ref}/.github/workflows/_extension_distribution.yml"
)

# The branch the community build uses for the newest DuckDB release (v2.0.1:
# duckdb/community-extensions build.yml; extension-ci-tools tracks v2.0.x on
# v2.0-cyanoptera).
DISTRIBUTION_REF = "v2.0-cyanoptera"

# Hard MSRV gate refs: quack-rs's MSRV must not exceed any toolchain pinned on
# these branches.
GATE_REFS = ["main", DISTRIBUTION_REF]

# Still-supported legacy DuckDB 1.x extension-ci-tools branches (1.5 until
# March 2027; 1.4 reached EOL in November 2026 and was dropped). Checked for
# workflow shape/fetch errors, with older legacy pins (such as 1.5's 1.86.0
# WASM job) reported as informational compatibility notes rather than hard
# gate failures.
LEGACY_1X_REFS = ["v1.5-variegata"]

# Three forms occur upstream, and the pattern must accept all of them: an
# exact ref (`dtolnay/rust-toolchain@1.86.0`, how the WebAssembly job pins the
# toolchain that constrains the MSRV), a SHA with the ref in a trailing comment
# (`@<sha> # 1.97.1`), and either one behind a YAML anchor
# (`uses: &rust-toolchain-action dtolnay/...`). The first version of this
# script matched only the SHA form without an anchor, so once upstream used an
# anchor it found nothing, and it never saw the `@1.86.0` pin at all.
TOOLCHAIN_PIN = re.compile(
    r"uses:\s*(?:&[\w-]+\s+)?dtolnay/rust-toolchain@"
    r"(?:[0-9a-f]{40}[ \t]*(?:#[ \t]*(?P<commented>[^\n]*))?|(?P<ref>[\w.-]+))"
)
# A SHA pin's comment names its toolchain in any of these styles: `# 1.86.0`,
# `# v1.86.0`, `# rust 1.86.0`. Read only the first word, a `v1.86.0` became
# `v1.86.0` (not a version) and `rust 1.86.0` became `rust`, both "floating":
# an upstream switch to either style would have silenced this guard.
COMMENT_VERSION = re.compile(r"(?<![\w.])v?(\d+\.\d+(?:\.\d+)?)(?![\w.])")
# The `toolchain:` input that a pin of the action's `master` branch requires
# (the style quack-rs's own workflows use): `@<sha> # master` then
# `toolchain: 1.86.0`. Only the input says which Rust that is.
TOOLCHAIN_INPUT = re.compile(r"(?m)^[ \t]*toolchain:[ \t]*[\"']?(?P<value>[^\"'\s#]+)")

SELF_TEST = {
    "        uses: dtolnay/rust-toolchain@1.86.0": ["1.86.0"],
    "        uses: dtolnay/rust-toolchain@stable": ["stable"],
    "        uses: &rust-toolchain-action dtolnay/rust-toolchain@"
    "46511b1c83438f0dd37c02d843619ece5a4abb5b # 1.97.1": ["1.97.1"],
    "      - uses: dtolnay/rust-toolchain@"
    "e2a55d2ffb04f378e9626c28d38b36d230d1e12f # master 2026-10-08": ["master"],
    "      - uses: dtolnay/rust-toolchain@"
    "46511b1c83438f0dd37c02d843619ece5a4abb5b # v1.86.0": ["1.86.0"],
    "      - uses: dtolnay/rust-toolchain@"
    "46511b1c83438f0dd37c02d843619ece5a4abb5b # rust 1.86.0": ["1.86.0"],
    "      - uses: dtolnay/rust-toolchain@46511b1c83438f0dd37c02d843619ece5a4abb5b": ["(no comment)"],
    "      - uses: dtolnay/rust-toolchain@683b588c487a69d01f6c6ddf40f036ff682cc2c8 # master\n"
    "        with:\n          toolchain: 1.86.0": ["master", "1.86.0"],
    "        with:\n          toolchain: \"1.85\"  # wasm": ["1.85"],
}


def pin_of(match: re.Match[str]) -> str:
    if match.group("ref") is not None:
        return match.group("ref")
    comment = (match.group("commented") or "").strip()
    version = COMMENT_VERSION.search(comment)
    if version:
        return version.group(1)
    return comment.split()[0] if comment else "(no comment)"


def pins_in(workflow: str) -> list[str]:
    found = [(m.start(), pin_of(m)) for m in TOOLCHAIN_PIN.finditer(workflow)]
    found += [(m.start(), m.group("value")) for m in TOOLCHAIN_INPUT.finditer(workflow)]
    return [pin for _, pin in sorted(found)]
SEMVER = re.compile(r"^(\d+)\.(\d+)(?:\.(\d+))?$")


def msrv() -> tuple[int, int, int]:
    match = re.search(r'(?m)^rust-version\s*=\s*"([^"]+)"', CARGO_TOML.read_text())
    if not match:
        sys.exit("could not find rust-version in Cargo.toml")
    return parse(match.group(1)) or sys.exit(f"unparseable rust-version {match.group(1)!r}")


def parse(version: str) -> tuple[int, int, int] | None:
    match = SEMVER.match(version.removeprefix("v"))
    if not match:
        return None
    major, minor, patch = match.groups()
    return int(major), int(minor), int(patch or 0)


def render(version: tuple[int, int, int]) -> str:
    return ".".join(str(part) for part in version)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--ref",
        action="append",
        help=(
            "extension-ci-tools ref to check as a hard gate; repeatable "
            f"(default gates: {', '.join(GATE_REFS)}; "
            f"informational legacy 1.x: {', '.join(LEGACY_1X_REFS)})"
        ),
    )
    args = parser.parse_args()
    if args.ref:
        gate_refs = list(args.ref)
        legacy_refs: list[str] = []
    else:
        gate_refs = list(GATE_REFS)
        legacy_refs = list(LEGACY_1X_REFS)

    for line, want in SELF_TEST.items():
        got = pins_in(line)
        if got != want:
            print(f"self-test failed: {line.strip()!r} gave {got}, expected {want!r}")
            return 1
    # A pin that names a release is a constraint, however it is spelled.
    for text, want in {"1.86.0": (1, 86, 0), "v1.86.0": (1, 86, 0), "1.85": (1, 85, 0), "stable": None}.items():
        if parse(text) != want:
            print(f"self-test failed: parse({text!r}) gave {parse(text)}, expected {want}")
            return 1

    ours = msrv()
    print(f"quack-rs MSRV: {render(ours)}")

    def fetch_pins(ref: str, label: str) -> tuple[int, list[str]]:
        url = WORKFLOW_URL.format(ref=ref)
        try:
            workflow = read_with_retry(url, 60).decode("utf-8")
        except urllib.error.HTTPError as error:
            if 400 <= error.code < 500 and error.code != 429:
                print(f"::error::{url} answered HTTP {error.code}: the workflow moved")
                return 1, []
            print(f"::warning::could not fetch {url}: {error}")
            return 2, []
        except Exception as error:  # noqa: BLE001 - network, DNS, TLS, timeouts: "could not check"
            print(f"::warning::could not fetch {url}: {error}")
            return 2, []
        found = pins_in(workflow)
        if not found:
            print(
                "::error::found no dtolnay/rust-toolchain pins in "
                f"{url}: the workflow layout changed"
            )
            return 1, []
        print(f"{ref} ({label}): {', '.join(sorted(set(found)))}")
        return 0, found

    gate_pins: list[str] = []
    for ref in gate_refs:
        status, found = fetch_pins(ref, "gate")
        if status != 0:
            return status
        gate_pins.extend(found)

    legacy_pins_by_ref: list[tuple[str, list[str]]] = []
    for ref in legacy_refs:
        status, found = fetch_pins(ref, "legacy 1.x, informational")
        if status != 0:
            return status
        legacy_pins_by_ref.append((ref, found))

    problems = []
    for pin in sorted(set(gate_pins)):
        pinned = parse(pin)
        if pinned is None:
            # "stable", "nightly", a branch name — tracks current Rust, so it
            # can build any reasonable MSRV.
            print(f"  {pin:<10} floating toolchain, not a constraint")
            continue
        verdict = "ok" if pinned >= ours else "TOO OLD"
        print(f"  {pin:<10} pinned toolchain (gate) — {verdict}")
        if pinned < ours:
            problems.append(pin)

    legacy_notes: list[tuple[str, str]] = []
    for ref, found in legacy_pins_by_ref:
        for pin in sorted(set(found)):
            pinned = parse(pin)
            if pinned is None:
                print(f"  {pin:<10} floating toolchain ({ref}), not a constraint")
                continue
            if pinned >= ours:
                print(f"  {pin:<10} pinned toolchain ({ref}) — ok")
            else:
                print(
                    f"  {pin:<10} pinned toolchain ({ref}, legacy 1.x) — "
                    f"older than MSRV {render(ours)} (informational)"
                )
                legacy_notes.append((ref, pin))

    if legacy_notes:
        print()
        for ref, pin in legacy_notes:
            print(
                f"NOTE (legacy 1.x): extension-ci-tools {ref} pins Rust {pin} "
                f"(legacy 1.x WASM job), which is older than quack-rs's MSRV "
                f"{render(ours)}. Extensions targeting {ref} WebAssembly builds "
                "must either use quack-rs < 0.21 or list wasm_* in "
                "description.yml's excluded_platforms."
            )

    if problems:
        print()
        for pin in problems:
            print(
                f"FAIL: gated extension-ci-tools ref pins Rust {pin}, but "
                f"quack-rs requires {render(ours)}. Extensions built with "
                "quack-rs cannot be produced for the platforms that job covers. "
                "Lower rust-version, or accept that those platforms must be "
                "listed in description.yml's excluded_platforms."
            )
        return 1

    print("\nOK: every gated pinned toolchain can build quack-rs")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
