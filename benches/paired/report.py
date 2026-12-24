# SPDX-License-Identifier: MIT
"""Recreate paired medians, ranges and paired bootstrap intervals."""
import csv
import json
import random
from pathlib import Path
from statistics import median

HERE = Path(__file__).parent
rng = random.Random(215)


def interval(left, right):
    changes = [(y - x) * 100 / x for x, y in zip(left, right, strict=True)]
    draws = sorted(median(rng.choices(changes, k=len(changes))) for _ in range(10000))
    return f"{median(changes):+.1f}% [{draws[249]:+.1f}, {draws[9749]:+.1f}]"


def summary(values):
    return f"{median(values):.4g} ({min(values):.4g}–{max(values):.4g})"


def table(data, engine=False):
    print("| Case | Base | Candidate | Raw | Candidate vs base |")
    print("|---|---:|---:|---:|---:|")
    for case, variants in data.items():
        base, new = variants["base"], variants["candidate"]
        raw = variants.get("raw")
        stats = [summary(v) if v else "—" for v in [base, new, raw]]
        if engine:
            def blocks(v):
                if len(v) != 15:
                    raise ValueError("expected five sessions of three")
                return [median(v[i:i+3]) for i in range(0, 15, 3)]
            base, new = blocks(base), blocks(new)
        print("|", case, "|", " | ".join(stats), "|", interval(base, new), "|")


cases = {}
with (HERE / "samples.csv").open() as file:
    for row in csv.DictReader(file):
        name = row["case"] + " " + row["size"]
        samples = cases.setdefault(name, {}).setdefault(row["variant"], [])
        if int(row["pair"]) != len(samples):
            raise ValueError("unpaired sample")
        samples.append(int(row["ns"]) / 1e6)
for key, variants in cases.items():
    if any(len(v) != (10 if key.startswith("groups") else 12) for v in variants.values()):
        raise ValueError(key)
table(cases)
print()
cases = {}
for key, case in json.loads((HERE / "engine.json").read_text()).items():
    samples = case["seconds"]
    cases[key] = {label: [t * 1000 for t in samples[name]] for label, name in
                  [("base", "base"), ("candidate", "new"), ("raw", "hand-written")]}
table(cases, engine=True)
print()
with (HERE / "short.csv").open() as file:
    short = list(csv.DictReader(file))
if [int(r["pair"]) for r in short] != list(range(12)):
    raise ValueError("incomplete short-read run")
table({"17-byte reads": {
    "base": [int(r["first_ns"]) / 1e6 for r in short],
    "candidate": [int(r["reuse_ns"]) / 1e6 for r in short],
}})
