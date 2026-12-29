#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Exercise both quality tools on a disposable two-package repository."""

import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SOURCES = {"quack-rs": "src/lib.rs", "quack-rs-tools": "crates/quack-rs-tools/src/lib.rs"}
CODE = """pub fn visible(value: bool) -> bool { value }
#[test]
fn both_values() {
    assert!(visible(true));
    assert!(!visible(false));
}
"""
SDK_FEATURE_CODE = """
#[cfg(feature = "duckdb-2-0")]
pub fn v2_only(value: bool) -> bool { value }
#[cfg(all(test, feature = "duckdb-2-0"))]
#[test]
fn v2_only_both_values() {
    assert!(v2_only(true));
    assert!(!v2_only(false));
}
"""
TOOLS_FEATURE_CODE = """
#[cfg(feature = "bundled-test-prebuilt")]
pub fn db_only(value: bool) -> bool { value }
#[cfg(all(test, feature = "bundled-test-prebuilt"))]
#[test]
fn db_only_both_values() {
    assert!(db_only(true));
    assert!(!db_only(false));
}
"""
TOOLS_BIN_CODE = """fn helper(value: bool) -> bool { value }
fn main() { let _ = helper(true); }
#[test]
fn helper_both_values() {
    assert!(helper(true));
    assert!(!helper(false));
}
"""


def run(*cmd, success=True, env=None):
    result = subprocess.run(
        cmd,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        env=env,
    )
    if success != (result.returncode == 0):
        raise RuntimeError(f"{cmd} exited {result.returncode}\n{result.stdout}")
    return result.stdout


def fixture():
    for package, source in SOURCES.items():
        path = Path(source)
        path.parent.mkdir(parents=True)
        extra = SDK_FEATURE_CODE if package == "quack-rs" else TOOLS_FEATURE_CODE
        path.write_text(CODE + extra)
        manifest = f'[package]\nname = "{package}"\nversion = "0.21.0"\nedition = "2021"\n'
        if package == "quack-rs":
            manifest += '[workspace]\nmembers = ["crates/quack-rs-tools"]\n'
            manifest += '[features]\nduckdb-2-0 = []\ncapi-v2-unstable = []\n'
        else:
            manifest += '[features]\nduckdb-2-0 = []\ncapi-v2-unstable = []\nbundled-test-prebuilt = []\n'
        (path.parent.parent / "Cargo.toml").write_text(manifest)
    bin_path = Path("crates/quack-rs-tools/src/bin/tool.rs")
    bin_path.parent.mkdir(parents=True, exist_ok=True)
    bin_path.write_text(TOOLS_BIN_CODE)
    run("git", "init", "-q")
    run("git", "add", ".")
    commit("base")
    run("git", "tag", "base")


def commit(message):
    run("git", "-c", "user.name=Fixture", "-c", "user.email=test@example.org",
        "commit", "-qam", message)


def mutations():
    selector = ROOT / "scripts/mutation-files.py"
    runner = ROOT / "scripts/run-workspace-mutants.py"
    reporter = ROOT / "scripts/mutants-report.sh"
    run(sys.executable, selector, "absent", success=False)
    command = ["cargo", "mutants", "--workspace"]
    paths = list(SOURCES.values())
    for case in [paths[:1], paths[1:], paths]:
        for source in paths:
            extra = SDK_FEATURE_CODE if source == "src/lib.rs" else TOOLS_FEATURE_CODE
            Path(source).write_text(CODE + extra + ("// changed\n" if source in case else ""))
        commit(str(case))
        selected = run(sys.executable, selector, "base").splitlines()
        if sorted(selected) != sorted(case):
            raise RuntimeError(f"expected {case}, got {selected}")
        flags = [arg for path in selected for arg in ("--file", path)]
        files = run(*command, *flags, "--list-files").splitlines()
        if sorted(files) != sorted(case):
            raise RuntimeError(f"mutants selected {files}, expected {case}")

    # Exercise the actual per-package workspace runner in incremental mode with
    # asymmetric features (`bundled-test-prebuilt` exists ONLY on quack-rs-tools).
    run(
        sys.executable,
        runner,
        "--mode",
        "incremental",
        "--files-csv",
        ",".join(paths),
        "--output",
        ".",
        "--",
        "--re",
        "with false",
    )
    caught = Path("mutants.out/caught.txt").read_text()
    unviable = Path("mutants.out/unviable.txt").read_text().strip()
    if unviable:
        raise RuntimeError(f"expected 0 unviable mutants, got:\n{unviable}")
    for expected in (
        "src/lib.rs:",
        "replace v2_only -> bool with false",
        "crates/quack-rs-tools/src/lib.rs:",
        "replace db_only -> bool with false",
    ):
        if expected not in caught:
            raise RuntimeError(f"missing expected caught mutant {expected!r} in:\n{caught}")
    env = dict(os.environ, MUTANTS_EXIT="0")
    run("bash", reporter, "incremental", "mutants.out", env=env)

    # Full mode must also cover both packages including quack-rs-tools binaries,
    # with zero unviable mutants and a passing report gate.
    run(
        sys.executable,
        runner,
        "--mode",
        "full",
        "--output",
        ".",
        "--",
        "--re",
        "with false",
    )
    full_caught = Path("mutants.out/caught.txt").read_text()
    full_unviable = Path("mutants.out/unviable.txt").read_text().strip()
    if full_unviable:
        raise RuntimeError(f"expected 0 unviable mutants in full mode, got:\n{full_unviable}")
    for expected in (
        "src/lib.rs:",
        "crates/quack-rs-tools/src/lib.rs:",
        "crates/quack-rs-tools/src/bin/tool.rs:",
    ):
        if expected not in full_caught:
            raise RuntimeError(f"full sweep missed {expected!r}:\n{full_caught}")
    run("bash", reporter, "full", "mutants.out", env=env)

    # Config exclude_globs must still suppress excluded files in incremental mode.
    Path(".cargo").mkdir(exist_ok=True)
    Path(".cargo/mutants.toml").write_text('exclude_globs = ["src/lib.rs"]\n')
    run(
        sys.executable,
        runner,
        "--mode",
        "incremental",
        "--files-csv",
        "src/lib.rs",
        "--output",
        ".",
    )
    if Path("mutants.out/mutants.json").read_text().strip() != "[]":
        raise RuntimeError("excluded file unexpectedly generated mutants")
    run("bash", reporter, "incremental", "mutants.out", env=env)
    print(full_caught)


def semver():
    for package, source in SOURCES.items():
        Path(source).write_text("pub fn replacement() {}\n")
        report = run("cargo", "semver-checks", "check-release", "--package", package,
                     "--baseline-rev", "base", "--release-type", "patch",
                     "--default-features", "--color", "never", success=False)
        if "function_missing" not in report or "visible" not in report:
            raise RuntimeError(report)
        print(f"{package} detected removal of visible")
        extra = SDK_FEATURE_CODE if package == "quack-rs" else TOOLS_FEATURE_CODE
        Path(source).write_text(CODE + extra)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "repo"
        repo.mkdir()
        os.chdir(repo)
        os.environ["CARGO_TARGET_DIR"] = str(Path(tmp) / "target")
        fixture()
        {"mutations": mutations, "semver": semver}[sys.argv[1]]()
