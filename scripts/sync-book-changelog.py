#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Ensure book/src/reference/changelog.md includes the root CHANGELOG.md via mdBook.

Instead of committing a duplicated ~340 KB copy of CHANGELOG.md in the book,
`book/src/reference/changelog.md` uses mdBook's native `{{#include ...}}`
directive so CHANGELOG.md stays the single source of truth.

Usage:
    scripts/sync-book-changelog.py            # write the include stub
    scripts/sync-book-changelog.py --check    # exit 1 if out of sync
"""

from __future__ import annotations

import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
SRC = ROOT / "CHANGELOG.md"
DST = ROOT / "book" / "src" / "reference" / "changelog.md"

STUB = """<!-- SPDX-License-Identifier: MIT -->
<!-- Managed by scripts/sync-book-changelog.py. Edit CHANGELOG.md at the repository root instead. -->

{{#include ../../../CHANGELOG.md}}
"""


def main() -> int:
    if not SRC.is_file():
        sys.exit(f"{SRC}: missing root CHANGELOG.md")
    if "--check" in sys.argv[1:]:
        have = DST.read_text(encoding="utf-8") if DST.exists() else ""
        if have == STUB:
            print(f"{DST.relative_to(ROOT)} includes CHANGELOG.md via mdBook")
            return 0
        print(f"{DST.relative_to(ROOT)} is OUT OF SYNC with the canonical include stub.")
        print("Run: scripts/sync-book-changelog.py")
        return 1
    DST.write_text(STUB, encoding="utf-8")
    print(f"wrote {DST.relative_to(ROOT)} ({len(STUB)} bytes)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
