#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Build the development site with each package's docs.rs features."""

from pathlib import Path
import subprocess
import tomllib

features = []
for path in ("Cargo.toml", "crates/quack-rs-tools/Cargo.toml"):
    package = tomllib.loads(Path(path).read_text())["package"]
    for feature in package["metadata"]["docs"]["rs"]["features"]:
        features.append(f"{package['name']}/{feature}")
subprocess.run(["cargo", "doc", "--locked", "--workspace", "--no-deps",
                "--features", ",".join(features)], check=True)
