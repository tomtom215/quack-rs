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


def run(*cmd, success=True):
    result = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    if success != (result.returncode == 0):
        raise RuntimeError(f"{cmd} exited {result.returncode}\n{result.stdout}")
    return result.stdout


def fixture():
    for package, source in SOURCES.items():
        path = Path(source)
        path.parent.mkdir(parents=True)
        path.write_text(CODE)
        manifest = f'[package]\nname = "{package}"\nversion = "0.21.0"\nedition = "2021"\n'
        if package == "quack-rs":
            manifest += '[workspace]\nmembers = ["crates/quack-rs-tools"]\n'
        (path.parent.parent / "Cargo.toml").write_text(manifest)
    run("git", "init", "-q")
    run("git", "add", ".")
    commit("base")
    run("git", "tag", "base")


def commit(message):
    run("git", "-c", "user.name=Fixture", "-c", "user.email=test@example.org",
        "commit", "-qam", message)


def mutations():
    selector = ROOT / "scripts/mutation-files.py"
    run(sys.executable, selector, "absent", success=False)
    command = ["cargo", "mutants", "--workspace"]
    paths = list(SOURCES.values())
    for case in [paths[:1], paths[1:], paths]:
        for source in paths:
            Path(source).write_text(CODE + ("// changed\n" if source in case else ""))
        commit(str(case))
        selected = run(sys.executable, selector, "base").splitlines()
        if sorted(selected) != sorted(case):
            raise RuntimeError(f"expected {case}, got {selected}")
        flags = [arg for path in selected for arg in ("--file", path)]
        files = run(*command, *flags, "--list-files").splitlines()
        if sorted(files) != sorted(case):
            raise RuntimeError(f"mutants selected {files}, expected {case}")
    if sorted(run(*command, "--list-files").splitlines()) != sorted(paths):
        raise RuntimeError("full sweep missed a package")
    run(*command, *flags, "--cargo-arg=--lib", "--cargo-arg=--bins",
        "--re", "replace visible -> bool with false")
    caught = Path("mutants.out/caught.txt").read_text()
    for path in paths:
        if path + ":" not in caught:
            raise RuntimeError(f"missing caught mutant for {path}: {caught}")
    print(caught)


def semver():
    for package, source in SOURCES.items():
        Path(source).write_text("pub fn replacement() {}\n")
        report = run("cargo", "semver-checks", "check-release", "--package", package,
                     "--baseline-rev", "base", "--release-type", "patch",
                     "--default-features", "--color", "never", success=False)
        if "function_missing" not in report or "visible" not in report:
            raise RuntimeError(report)
        print(f"{package} detected removal of visible")
        Path(source).write_text(CODE)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        repo = Path(tmp) / "repo"
        repo.mkdir()
        os.chdir(repo)
        os.environ["CARGO_TARGET_DIR"] = str(Path(tmp) / "target")
        fixture()
        {"mutations": mutations, "semver": semver}[sys.argv[1]]()
