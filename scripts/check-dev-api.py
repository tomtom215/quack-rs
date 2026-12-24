#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Validate generated and deployed rustdoc using page titles, including soft 404s."""

from pathlib import Path
import sys
import time
import urllib.request

pages = (
    "quack_rs", "quack_rs/v2", "quack_rs/arrow",
    "quack_rs_tools", "quack_rs_tools/scaffold", "quack_rs_tools/testing",
    "quack_rs_tools/testing/in_memory_db", "quack_rs_tools/validate",
    "quack_rs_tools/validate/description_yml", "quack_rs_tools/validate/function_name",
)
online = sys.argv[1] == "--deployed"
pending = set(pages)
for attempt in range(10 if online else 1):
    for module in sorted(pending):
        path = f"dev/api/{module}/index.html"
        try:
            if online:
                # The site rejects Python's generic client identifier (HTTP 403).
                request = urllib.request.Request(
                    f"https://quack-rs.com/{path}",
                    headers={"User-Agent": "quack-rs documentation verifier"},
                )
                with urllib.request.urlopen(request, timeout=10) as response:
                    content = response.read().decode()
            else:
                content = (Path(sys.argv[1]) / path).read_text()
        except OSError as error:
            print(f"{path} unavailable ({error})")
            continue
        if f"<title>{module.replace('/', '::')} - Rust</title>" in content:
            print(f"Verified {path}")
            pending.remove(module)
    if not pending:
        break
    if online and attempt < 9:
        time.sleep(15)
if pending:
    sys.exit(f"Missing or unexpected rustdoc pages: {sorted(pending)}")
