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


if __name__ == "__main__":
    unittest.main()
