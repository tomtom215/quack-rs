#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline regression tests for bundled CI and the scaffold action mirror."""

import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPTS = Path(__file__).resolve().parent


class BundledCache(unittest.TestCase):
    def test_target_cache_must_be_disabled_on_the_cache_step(self):
        guard = runpy.run_path(str(SCRIPTS / "check-ci-aggregate.py"))
        check = guard["bundled_cache_errors"]
        for workflow, name in (("CI", "test-bundled"), ("CI", "test-bundled-duckdb-2-0"),
                               ("COVERAGE", "coverage")):
            with self.subTest(job=name):
                jobs = guard["parse_jobs"](guard[workflow].read_text(encoding="utf-8"))
                self.assertEqual(check(jobs, (name,)), [])
                lines = jobs[name]["lines"]
                broken = [line for line in lines if "cache-targets:" not in line]
                broken.extend(["      - name: Other step", "        with:", "          cache-targets: false"])
                self.assertEqual(len(check({name: {"lines": broken}}, (name,))), 1)


class ScaffoldPins(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        self.script = root / "scripts/check-action-pins.py"
        self.script.parent.mkdir()
        shutil.copyfile(SCRIPTS / self.script.name, self.script)
        self.workflow = root / ".github/workflows/ci.yml"
        self.template = root / "crates/quack-rs-tools/src/scaffold/templates_ci.rs"
        self.workflow.parent.mkdir(parents=True)
        self.template.parent.mkdir(parents=True)
        self.old = "a" * 40 + " # v1"
        self.new = "b" * 40 + " # v2"
        self.workflow.write_text(
            f"- uses: actions/cache/restore@{self.new}\n- uses: other/action@{self.new}\n",
            encoding="utf-8",
        )
        self.original = (
            f'const CACHE: &str =\n    "actions/cache@{self.old}";\n'
            f'const LOCAL: &str = "local/only@{self.old}";\n'
        )
        self.template.write_text(self.original, encoding="utf-8")

    def check(self, *args, status=0):
        result = subprocess.run([sys.executable, self.script, *args], capture_output=True, text=True)
        self.assertEqual(result.returncode, status, result.stdout + result.stderr)
        return result.stdout

    def test_sync_only_shared_pins(self):
        self.assertIn("update the scaffold", self.check(status=1))
        self.assertEqual(self.template.read_text(encoding="utf-8"), self.original)
        self.check("--sync")
        self.assertEqual(self.template.read_text(encoding="utf-8"), self.original.replace(self.old, self.new, 1))
        self.assertNotIn("Updated", self.check("--sync"))
        self.check()

    def test_conflicting_workflow_pins_prevent_writes(self):
        with self.workflow.open("a", encoding="utf-8") as workflow:
            workflow.write(f"- uses: other/action@{self.old}\n")
        self.assertIn("pinned 2 ways", self.check("--sync", status=1))
        self.assertEqual(self.template.read_text(encoding="utf-8"), self.original)


class WorkspaceMutantsRunner(unittest.TestCase):
    def setUp(self):
        self.mod = runpy.run_path(str(SCRIPTS / "run-workspace-mutants.py"))

    def test_package_features_never_pass_tools_only_feature_to_sdk(self):
        pkgs = {p.name: p for p in self.mod["PACKAGES"]}
        self.assertIn("quack-rs", pkgs)
        self.assertIn("quack-rs-tools", pkgs)
        sdk_feats = set(pkgs["quack-rs"].features.split(","))
        tools_feats = set(pkgs["quack-rs-tools"].features.split(","))
        self.assertNotIn("bundled-test-prebuilt", sdk_feats)
        self.assertIn("bundled-test-prebuilt", tools_feats)

    def test_partition_files_and_reject_unknown(self):
        partition = self.mod["partition_files"]
        parts = partition(["src/lib.rs", "crates/quack-rs-tools/src/lib.rs", "src/abi.rs"])
        self.assertEqual(parts["quack-rs"], ["src/lib.rs", "src/abi.rs"])
        self.assertEqual(parts["quack-rs-tools"], ["crates/quack-rs-tools/src/lib.rs"])
        with self.assertRaises(ValueError):
            partition(["examples/hello-ext/src/lib.rs"])

    def test_combine_exit_codes_preserves_baseline_and_fatal_failures(self):
        combine = self.mod["combine_exit_codes"]
        self.assertEqual(combine([]), 0)
        self.assertEqual(combine([0, 0]), 0)
        self.assertEqual(combine([0, 2]), 2)
        self.assertEqual(combine([3, 0]), 3)
        self.assertEqual(combine([2, 3]), 2)
        self.assertEqual(combine([0, 4]), 4)
        self.assertEqual(combine([2, 4]), 4)
        self.assertEqual(combine([0, 70]), 70)

    def test_merge_outputs_combines_results_and_guards_missing_json(self):
        merge = self.mod["merge_outputs"]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pkg1 = root / "p1"
            pkg2 = root / "p2"
            pkg1.mkdir()
            pkg2.mkdir()
            (pkg1 / "caught.txt").write_text("src/a.rs:1: caught\n", encoding="utf-8")
            (pkg1 / "missed.txt").write_text("", encoding="utf-8")
            (pkg1 / "timeout.txt").write_text("", encoding="utf-8")
            (pkg1 / "unviable.txt").write_text("", encoding="utf-8")
            (pkg1 / "mutants.json").write_text('[{"file": "src/a.rs"}]', encoding="utf-8")

            (pkg2 / "caught.txt").write_text("crates/quack-rs-tools/src/b.rs:2: caught\n", encoding="utf-8")
            (pkg2 / "missed.txt").write_text("crates/quack-rs-tools/src/b.rs:3: missed\n", encoding="utf-8")
            (pkg2 / "timeout.txt").write_text("", encoding="utf-8")
            (pkg2 / "unviable.txt").write_text("", encoding="utf-8")
            (pkg2 / "mutants.json").write_text('[{"file": "crates/quack-rs-tools/src/b.rs"}]', encoding="utf-8")

            out = root / "out"
            merge(out, [("quack-rs", pkg1), ("quack-rs-tools", pkg2)], True)
            self.assertIn("src/a.rs:1: caught", (out / "mutants.out/caught.txt").read_text(encoding="utf-8"))
            self.assertIn("b.rs:2: caught", (out / "mutants.out/caught.txt").read_text(encoding="utf-8"))
            self.assertIn("b.rs:3: missed", (out / "mutants.out/missed.txt").read_text(encoding="utf-8"))
            self.assertIn("src/a.rs", (out / "mutants.out/mutants.json").read_text(encoding="utf-8"))
            self.assertIn("b.rs", (out / "mutants.out/mutants.json").read_text(encoding="utf-8"))
            self.assertTrue((out / "mutants.out/packages/quack-rs/caught.txt").is_file())
            self.assertTrue((out / "mutants.out/packages/quack-rs-tools/missed.txt").is_file())

            # If one package failed fatally without writing mutants.json, do not emit a partial mutants.json.
            (pkg2 / "mutants.json").unlink()
            merge(out, [("quack-rs", pkg1), ("quack-rs-tools", pkg2)], False)
            self.assertFalse((out / "mutants.out/mutants.json").exists())


if __name__ == "__main__":
    unittest.main()
