#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Offline regression fixtures for release checks."""
import contextlib
import importlib.util
import io
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch


def load(name):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(name + ".py"))
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


metadata = load("check-release-metadata")
controls = load("check-release-controls")
site = load("build-versioned-site")


class ReleaseTests(unittest.TestCase):
    def test_metadata_rejects_stale_tools(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            for path in ["Cargo.toml", "crates/quack-rs-tools/Cargo.toml", "SECURITY.md",
                         "CITATION.cff", "README.md", "CHANGELOG.md", "scripts/build-versioned-site.py",
                         *(p for p, _ in metadata.LOCKFILES)]:
                (root / path).parent.mkdir(exist_ok=True, parents=True)
                shutil.copy(metadata.ROOT / path, root / path)
            with patch.object(metadata, "ROOT", root), contextlib.redirect_stdout(io.StringIO()) as out:
                self.assertEqual(metadata.main(), 0, out.getvalue())
                version = metadata.tomllib.loads(metadata.read("Cargo.toml"))["workspace"]["package"]["version"]
                if "-" not in version:
                    for dest in ("book/src/testing.md", "crates/quack-rs-tools/src/testing/in_memory_db.rs"):
                        file = root / dest
                        file.parent.mkdir(exist_ok=True, parents=True)
                        file.write_text('quack-rs-tools = { version = "0.0", features = ["bundled-test"] }')
                        self.assertEqual(metadata.main(), 1)
                        self.assertIn(dest, out.getvalue())
                        file.unlink()
                for path, key in [("crates/quack-rs-tools/Cargo.toml", 'quack-rs = { version = "'),
                                  ("Cargo.lock", 'name = "quack-rs-tools"\nversion = "')]:
                    old = metadata.read(path)
                    self.assertIn(key + version, old)
                    (root / path).write_text(old.replace(key + version, key + "0.0.0"))
                    self.assertEqual(metadata.main(), 1)
                    (root / path).write_text(old)

    def test_site_rollover_requires_a_stable_tag(self):
        with patch.object(site, "MIN_RELEASE", (0, 21, 0)):
            tags = ["v0.19.0", "v0.20.0", "v0.21.0", "v0.22.0-rc.1"]
            self.assertEqual([t for _, t in site.release_lines(tags)], ["v0.21.0", "v0.20.0"])
            self.assertEqual([t for _, t in site.release_lines(tags + ["v0.22.0"])],
                             ["v0.22.0", "v0.21.0"])

    def test_controls_fail_closed(self):
        env = {"protection_rules": [{"type": "required_reviewers", "reviewers": [{"id": 1}]}],
               "deployment_branch_policy": {"custom_branch_policies": True, "protected_branches": False}}
        rules = {"conditions": {"ref_name": {"include": ["refs/tags/v*"], "exclude": []}},
                 "rules": [{"type": k} for k in ("creation", "update", "deletion")]}
        policies = {"total_count": 1, "branch_policies": [{"type": "tag", "name": "v*"}]}
        tag = {"verification": {"verified": True}, "object": {"type": "commit", "sha": "commit"}}
        responses = {
            "rules/branches/main": [{"type": "pull_request"}, {"type": "required_status_checks", "parameters": {
                "required_status_checks": [{"context": "CI passed"}]}}],
            "rulesets?includes_parents=true&per_page=100": [
                {"target": "tag", "enforcement": "active", "id": 1}],
            "rulesets/1": rules, "environments/crates-io": env,
            "environments/crates-io/deployment-branch-policies?per_page=100": policies,
            "git/tags/tag": tag,
        }
        def check():
            return controls.check(responses.__getitem__, "tag", "commit")
        self.assertEqual(check(), [])
        for target, change in [
            (responses, {"rules/branches/main": []}),
            (env, {"protection_rules": []}), (env, {"deployment_branch_policy": None}),
            (policies, {"total_count": 2}),
            (policies, {"branch_policies": [{"type": "branch", "name": "v*"}]}),
            (rules["conditions"]["ref_name"], {"exclude": ["refs/tags/v0.*"]}),
            (rules, {"rules": rules["rules"][1:]}),
            (tag["verification"], {"verified": False}), (tag["object"], {"sha": "other"}),
        ]:
            with patch.dict(target, change):
                self.assertTrue(check(), change)


if __name__ == "__main__":
    unittest.main()
