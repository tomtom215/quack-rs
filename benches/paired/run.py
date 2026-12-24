# SPDX-License-Identifier: MIT
"""Alternate complete processes. Rust times only the operations under study."""
import csv
import os
import subprocess
import tempfile
from pathlib import Path

TARGET = Path(os.environ.get("CARGO_TARGET_DIR", "target"))
CASES = {
    "warning": [0, 1, 10, 100, 1000, 10000],
    "file": [0, 1, 16, 100],
    "list": [32, 2048, 16384, 100000],
    "union": [2048],
    "arrow": ["checked", "invalid-huge", "invalid-interval"],
    "groups": [1, 1000],
}


def sample(label, case, arg):
    exe = TARGET / ("paired-" + ("base" if label == "raw" else label))
    command = [exe, case, "raw" if label == "raw" else str(arg)]
    return subprocess.check_output(command, text=True, timeout=60).strip().split(",")


def campaign(out, temp):
    out.writerow(["case", "size", "pair", "variant", "ns", "allocations", "detail", "result"])
    for case, sizes in CASES.items():
        for size in sizes:
            print(case, size, flush=True)
            arg = size
            if case == "file":
                arg = temp / "payload"
                with arg.open("wb") as f:
                    for _ in range(size):
                        f.write(bytes(range(256)) * 4096)
            labels = ["base", "candidate"]
            if size == "checked":
                labels.append("raw")
            expected = None
            for pair in range(-2, 10 if case == "groups" else 12):
                for label in labels if pair % 2 == 0 else reversed(labels):
                    fields = sample(label, case, arg)
                    if len(fields) != 4 or (expected is not None and fields[-1] != expected):
                        raise RuntimeError((case, size, label, fields, expected))
                    expected = fields[-1]
                    if pair >= 0:
                        out.writerow([case, size, pair, label, *fields])


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as work, Path(__file__).with_name("samples.csv").open("w") as file:
        campaign(csv.writer(file, lineterminator="\n"), Path(work))
