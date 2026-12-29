#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
# Copyright 2026 Tom F. <https://github.com/tomtom215/>
"""Run cargo-mutants per workspace package with package-specific Cargo features.

Why this script exists
----------------------
`quack-rs` and `quack-rs-tools` do not share an identical Cargo feature set:
`bundled-test-prebuilt` exists only on `quack-rs-tools` (where `testing::InMemoryDb`
lives behind `_duckdb-testing`).

Passing `--workspace --features duckdb-2-0,capi-v2-unstable,bundled-test-prebuilt`
to `cargo mutants` passes the unmutated workspace baseline, but when `cargo-mutants`
tests each individual mutant it invokes `cargo test --package <pkg> --features ...`.
For every mutant in `quack-rs`, Cargo immediately aborts with:

    error: the package `quack-rs` does not contain this feature: bundled-test-prebuilt

`cargo-mutants` classifies every such build error as `unviable`, which caused
100% of `quack-rs` (`src/`) mutants to be silently skipped as unviable while the
gate still printed a 100% mutation score.

Running `cargo mutants` once per workspace package with that package's own feature
list ensures:
- Each package's unmutated baseline validates its own `--features` list (an invalid
  feature fails immediately with exit code 4 instead of producing unviable mutants).
- Both `quack-rs` (`src/`) and `quack-rs-tools` (`crates/quack-rs-tools/src/`) are
  genuinely mutated and tested under the full feature set that covers their code.
- In incremental mode, changed files are partitioned by package prefix so a PR that
  touches only one package only builds and mutates that package.
- Sharding (`--shard k/n --sharding round-robin`) partitions each active package's
  mutants cleanly across shards with zero overlap and zero gaps.
- Outcome files (`caught.txt`, `missed.txt`, `timeout.txt`, `unviable.txt`, and
  `mutants.json`) are merged into `<output>/mutants.out/` for `scripts/mutants-report.sh`,
  and per-package outputs (including full logs) are preserved under
  `<output>/mutants.out/packages/<pkg>/`.
"""

from __future__ import annotations

import argparse
import json
import shutil
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass
from pathlib import Path
from typing import TextIO


@dataclass(frozen=True)
class PackageSpec:
    name: str
    source_prefix: str
    features: str
    cargo_args: tuple[str, ...]


PACKAGES: tuple[PackageSpec, ...] = (
    PackageSpec(
        name="quack-rs",
        source_prefix="src/",
        features="duckdb-2-0,capi-v2-unstable",
        cargo_args=("--lib",),
    ),
    PackageSpec(
        name="quack-rs-tools",
        source_prefix="crates/quack-rs-tools/src/",
        features="duckdb-2-0,capi-v2-unstable,bundled-test-prebuilt",
        cargo_args=("--lib", "--bins"),
    ),
)

OUTCOME_FILES: tuple[str, ...] = (
    "caught.txt",
    "missed.txt",
    "timeout.txt",
    "unviable.txt",
)


def load_config_excludes(config_path: Path) -> tuple[list[str], list[str]]:
    """Read `exclude_globs` and `exclude_re` from `.cargo/mutants.toml` if present.

    `--file` bypasses config-level excludes in `cargo-mutants`, so incremental runs
    must re-apply them as CLI flags to keep `.cargo/mutants.toml` authoritative.
    """
    if not config_path.is_file():
        return [], []
    with config_path.open("rb") as fh:
        cfg = tomllib.load(fh)
    globs = [str(g) for g in cfg.get("exclude_globs", []) if str(g)]
    regexes = [str(r) for r in cfg.get("exclude_re", []) if str(r)]
    return globs, regexes


def partition_files(files: list[str]) -> dict[str, list[str]]:
    """Partition changed Rust source paths by workspace package."""
    by_pkg: dict[str, list[str]] = {pkg.name: [] for pkg in PACKAGES}
    unknown: list[str] = []
    for raw in files:
        path = raw.strip()
        if not path:
            continue
        matched = False
        for pkg in PACKAGES:
            if path.startswith(pkg.source_prefix):
                by_pkg[pkg.name].append(path)
                matched = True
                break
        if not matched:
            unknown.append(path)
    if unknown:
        raise ValueError(
            "changed file(s) do not match any configured workspace package prefix: "
            + ", ".join(unknown)
        )
    return by_pkg


def combine_exit_codes(codes: list[int]) -> int:
    """Combine cargo-mutants exit codes across workspace packages.

    Non-{0, 2, 3} codes represent baseline or fatal execution errors and always
    take precedence (preferring exit 4 when any package failed its baseline).
    """
    if not codes:
        return 0
    if 4 in codes:
        return 4
    for code in codes:
        if code not in (0, 2, 3):
            return code
    if 2 in codes:
        return 2
    if 3 in codes:
        return 3
    return 0


def build_command(
    pkg: PackageSpec,
    mode: str,
    files: list[str],
    exclude_globs: list[str],
    exclude_res: list[str],
    stage_parent: Path,
    shard: str | None,
    timeout: int | None,
    jobs: int | None,
    in_place: bool,
    extra_mutants_args: list[str],
) -> list[str]:
    cmd: list[str] = ["cargo", "mutants"]
    if mode == "incremental":
        for path in files:
            cmd.extend(["--file", path])
        for glob in exclude_globs:
            cmd.extend(["--exclude", glob])
        for regex in exclude_res:
            cmd.extend(["--exclude-re", regex])

    cmd.extend(["--package", pkg.name])
    if pkg.features:
        cmd.extend(["--features", pkg.features])
    for cargo_arg in pkg.cargo_args:
        cmd.append(f"--cargo-arg={cargo_arg}")
    cmd.extend(["--output", str(stage_parent)])

    if shard:
        cmd.extend(["--shard", shard, "--sharding", "round-robin"])
    if timeout is not None:
        cmd.extend(["--timeout", str(timeout)])
    if jobs is not None:
        cmd.extend(["--jobs", str(jobs)])
    if in_place:
        cmd.append("--in-place")
    cmd.extend(extra_mutants_args)
    return cmd


def tee_line(line: str, log_fh: TextIO | None) -> None:
    sys.stdout.write(line)
    sys.stdout.flush()
    if log_fh is not None:
        log_fh.write(line)
        log_fh.flush()


def run_package(cmd: list[str], pkg_name: str, log_fh: TextIO | None) -> int:
    tee_line(f"\n=== cargo-mutants ({pkg_name}) ===\n", log_fh)
    tee_line("Command: " + " ".join(cmd) + "\n", log_fh)
    proc = subprocess.Popen(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        bufsize=1,
    )
    assert proc.stdout is not None
    for line in proc.stdout:
        tee_line(line, log_fh)
    rc = proc.wait()
    tee_line(f"=== cargo-mutants ({pkg_name}) exited {rc} ===\n", log_fh)
    return rc


def merge_outputs(
    output_dir: Path,
    ran_packages: list[tuple[str, Path]],
    all_normal_exits: bool,
) -> None:
    """Merge per-package `mutants.out` directories into `<output_dir>/mutants.out`."""
    merged_out = output_dir / "mutants.out"
    if merged_out.exists():
        shutil.rmtree(merged_out)
    merged_out.mkdir(parents=True, exist_ok=True)
    pkg_archive_root = merged_out / "packages"
    pkg_archive_root.mkdir(parents=True, exist_ok=True)

    for outcome_name in OUTCOME_FILES:
        chunks: list[str] = []
        for _, pkg_out in ran_packages:
            src = pkg_out / outcome_name
            if src.is_file():
                text = src.read_text(encoding="utf-8")
                if text:
                    chunks.append(text if text.endswith("\n") else text + "\n")
        (merged_out / outcome_name).write_text("".join(chunks), encoding="utf-8")

    # Preserve each package's full mutants.out (including per-mutant logs).
    for pkg_name, pkg_out in ran_packages:
        if pkg_out.is_dir():
            shutil.copytree(pkg_out, pkg_archive_root / pkg_name)

    # Merge `mutants.json` only if every active package produced a valid JSON list
    # (or no package failed fatally before generating mutants). Leaving it absent
    # on a fatal error ensures `mutants-report.sh` flags the broken run too.
    merged_mutants: list[object] = []
    mutants_json_complete = True
    for _, pkg_out in ran_packages:
        mj = pkg_out / "mutants.json"
        if not mj.is_file():
            mutants_json_complete = False
            break
        try:
            parsed = json.loads(mj.read_text(encoding="utf-8"))
        except json.JSONDecodeError:
            mutants_json_complete = False
            break
        if not isinstance(parsed, list):
            mutants_json_complete = False
            break
        merged_mutants.extend(parsed)

    if mutants_json_complete and (ran_packages or all_normal_exits):
        (merged_out / "mutants.json").write_text(
            json.dumps(merged_mutants, indent=2) + "\n",
            encoding="utf-8",
        )


def parse_args(argv: list[str]) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Run cargo-mutants per workspace package and merge mutants.out."
    )
    parser.add_argument(
        "--mode",
        choices=("full", "incremental"),
        required=True,
        help="Run a full sweep of all workspace packages or only changed files.",
    )
    parser.add_argument(
        "--output",
        default=".",
        help="Parent directory where merged `mutants.out/` will be written (default: `.`).",
    )
    parser.add_argument(
        "--files-csv",
        default="",
        help="Comma-separated changed Rust source paths (used in incremental mode).",
    )
    parser.add_argument(
        "--shard",
        default=None,
        help="Round-robin shard specification `k/n` passed to each active package.",
    )
    parser.add_argument(
        "--timeout",
        type=int,
        default=None,
        help="Per-mutant timeout in seconds passed to cargo-mutants.",
    )
    parser.add_argument(
        "--jobs",
        type=int,
        default=None,
        help="Parallel worker count passed to cargo-mutants.",
    )
    parser.add_argument(
        "--config",
        default=".cargo/mutants.toml",
        help="Path to mutants.toml whose excludes are re-applied in incremental mode.",
    )
    parser.add_argument(
        "--log-file",
        default=None,
        help="Optional path to tee the combined execution log into.",
    )
    parser.add_argument(
        "--in-place",
        action="store_true",
        help="Pass --in-place to cargo-mutants.",
    )
    parser.add_argument(
        "extra_args",
        nargs="*",
        help="Additional arguments forwarded to cargo-mutants (after `--`).",
    )
    return parser.parse_args(argv)


def main(argv: list[str]) -> int:
    args = parse_args(argv)
    output_dir = Path(args.output).resolve()
    output_dir.mkdir(parents=True, exist_ok=True)

    extra_args = list(args.extra_args)
    if extra_args and extra_args[0] == "--":
        extra_args = extra_args[1:]

    exclude_globs, exclude_res = load_config_excludes(Path(args.config))

    if args.mode == "incremental":
        raw_files = [f for f in args.files_csv.split(",") if f.strip()]
        if not raw_files:
            print(
                "error: --files-csv must list at least one changed file in incremental mode",
                file=sys.stderr,
            )
            return 1
        by_pkg = partition_files(raw_files)
        plan = [(pkg, by_pkg[pkg.name]) for pkg in PACKAGES if by_pkg[pkg.name]]
    else:
        plan = [(pkg, []) for pkg in PACKAGES]

    log_fh: TextIO | None = None
    if args.log_file:
        log_path = Path(args.log_file)
        log_path.parent.mkdir(parents=True, exist_ok=True)
        log_fh = log_path.open("w", encoding="utf-8")

    exit_codes: list[int] = []
    ran_packages: list[tuple[str, Path]] = []
    try:
        with tempfile.TemporaryDirectory(prefix="quack-mutants-stage-") as stage_tmp:
            stage_root = Path(stage_tmp)
            for pkg, files in plan:
                pkg_stage = stage_root / pkg.name
                pkg_stage.mkdir(parents=True, exist_ok=True)
                cmd = build_command(
                    pkg=pkg,
                    mode=args.mode,
                    files=files,
                    exclude_globs=exclude_globs,
                    exclude_res=exclude_res,
                    stage_parent=pkg_stage,
                    shard=args.shard,
                    timeout=args.timeout,
                    jobs=args.jobs,
                    in_place=args.in_place,
                    extra_mutants_args=extra_args,
                )
                rc = run_package(cmd, pkg.name, log_fh)
                exit_codes.append(rc)
                ran_packages.append((pkg.name, pkg_stage / "mutants.out"))

            combined = combine_exit_codes(exit_codes)
            merge_outputs(
                output_dir=output_dir,
                ran_packages=ran_packages,
                all_normal_exits=all(c in (0, 2, 3) for c in exit_codes),
            )
            return combined
    finally:
        if log_fh is not None:
            log_fh.close()


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
