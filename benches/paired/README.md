<!-- SPDX-License-Identifier: MIT -->
# Warning retention and performance probes

Run from a clean checkout on little-endian Linux x86-64. Use a DuckDB 2.0.1
release directory containing the CLI, shared library and matching headers.
Use an available CPU number on your machine. Keep other workloads off that
CPU. The two drivers overwrite their respective result files.

```sh
git worktree add --detach ../baseline e8680db4a108456fbf4116ce958a71e3db19a147
export DUCKDB_LIB_DIR=/path/to/duckdb-2.0.1
export LD_LIBRARY_PATH="$DUCKDB_LIB_DIR"
export CARGO_TARGET_DIR="$PWD/target"
bash benches/paired/build.sh ../baseline .
taskset -c 1 python3 benches/paired/run.py
taskset -c 1 python3 benches/engine/compare.py --base ../baseline --new . \
    --duckdb "$DUCKDB_LIB_DIR/duckdb" --workdir "$(mktemp -d)" \
    --rows 1000000 --sessions 5 --repeats 3 --json benches/paired/engine.json
# The short-read comparison also needs the initial PR commit.
git fetch origin refs/pull/174/head
taskset -c 1 python3 benches/paired/short.py > benches/paired/short.csv
python3 benches/paired/report.py
```

The worker runs as an example in temporary copies of the two workspaces,
with each workspace's locked release profile. Temporary changes are confined
to those copies. A behavior sentinel rejects stale builds. The candidate
worker applies the experimental Arrow patch before compiling. The SDK never
uses the raw export control. The experiment checks the native little-endian
layout of the two specific Arrow output types.

The [sample file](samples.csv) gives elapsed nanoseconds, successful Rust
allocations including reallocations, a case-specific detail and a checked
result. Warning detail is retained count and result is dropped count. File
detail is capacity in bytes and result is FNV-1a over the entire payload.
Each read also compares every byte to an independent standard library read.
Other detail values count released Arrow arrays or destroyed aggregate
states. The result field records items, rendered bytes, rejection counts or
the final aggregate sum. Every invocation has a 60-second deadline.

The [SQL file](engine.json) includes the answer, row count, Rust allocation
delta in an untimed process and wall seconds in session order. Neither
counter observes native DuckDB allocations. The global allocator adds
instrumentation cost, especially on allocation-heavy controls.

## Findings for Group I

The baseline was the merge of #173. The candidate used this change's
warning collector, read loop, list collection and union iterator. Arrow
index reuse and chunk-level state access are experiments only. Both
workers used the same guarded rendering code.

- **W27** measured 1,000 Critical arrivals with empty messages. Size 0
  denotes the non-full control (empty collector, limit 10,000). Other
  sizes start full of Critical warnings. At 10,000, rejecting an equal
  arrival went from 12.52 to 0.0244 µs per emit. The plan's historical
  10.8–11.6 µs was a separate measurement. The five queue lengths and at
  most four lower priorities bound selection work. A non-full emit cost
  about 8 ns more and a full one-slot collector about 0.55 ns more.
  Per-entry sequence numbers and queue slack cost memory. Snapshots
  and drains sort survivors outside the lock. These timings exclude
  sorting, allocating warning text and contention.
- **W35** used a repeating 0–255 byte pattern and a fresh file handle.
  Exact 1, 16 and 100 MiB reads took one Rust allocation each, down from
  two. Capacity fell from 2, 32 and 200 MiB to 1, 16 and 100 MiB. Empty
  reads retained the 64 KiB minimum. Capacity
  is independent of resident memory. The nonempty timing intervals
  include zero. Keep this change for the measured allocation reduction.
  After the first PR run exposed repeated zeroing on tiny reads under
  Miri, we repeated all four file cases with the final loop. The last
  table separately compares the [initial loop](https://github.com/tomtom215/quack-rs/commit/4024ba51a76263fdb7709831171938323f4224b0)
  against reusing the initialized window. Both read 131,111 bytes in
  steps of at most 17 into a prefixed buffer. The [raw timings](short.csv)
  cover 12 alternating pairs in separate processes after two warmups. All bytes and
  lengths matched. The other tables use the original campaign.
- **W36** collected 65,536 BIGINTs per sample. Each immutable list now
  supplies its length once and allocates its output once. Rust allocation
  calls fell from 8,192 to 2,048, 320 to 32 and 52 to 4 as length grew.
  Every child was decoded and checked outside the timer. The separate
  100,000-element rendering case compared all 688,890 bytes. Its interval
  spans zero. Leave recursive validation and rendering unchanged. The
  native tests cover nesting, SQL NULL, embedded NUL, invalid temporal
  values and constructor limits.
- **W37** alternated two flat 2,048-row chunks for 500 passes. Each
  eleventh row was NULL. The reference looked up child zero on every
  non-NULL row. The iterator resolves it 500 times, checks parent and tag
  validity and borrows the reader for one chunk. SQL and output checks
  were outside the timed scan. The 4,097-row regression includes a
  partial last chunk and checks exhaustion.
- **W38** kept the SDK list builder and scalar code unchanged. Matching
  geometric growth still left a gap to the raw loops. The raw four-item
  control took 8 ms at the median with either reservation policy. No
  isolated SDK optimization follows from that gap. All rows compared
  equal, including NULL positions. Only SDK trim allocated in Rust
  (1,000,000 calls in both builds). The string results overlap and
  control differences do not establish a defect. The CLI clock has
  millisecond resolution.
- **W39** exported two nullable columns (HUGEINT and INTERVAL) 300 times
  per sample. Every successful export was checked for length, validity,
  values and release outside the timer. Both checked variants rejected
  last-row decimal and interval overflow in all 300 attempts per case.
  Raw export only saw valid data. Sharing selection indices within an
  export reduced Rust allocations from 607 to 307 and helped this
  two-column case. The timing ranges overlap, the invalid cases showed
  no reliable benefit and this does not establish a general gain on
  other shapes. Keep the patch in the harness pending replication.
  No validation result survives a call.
- **W40** used one million consecutive integers in contiguous equal
  groups and identical DuckDB-allocated slots. Both loops split runs
  at group and 2,048-row boundaries. One resolved state per row and
  one per run. Each group matched its independent sum, the total was
  499999500000 and each slot's destructor ran once. Both intervals
  include zero. Sorted input, compiler barriers and the absence of
  engine grouping or scheduling limit inference. The SDK lifetime and
  panic checks are unchanged. The isolated initializer teardown tests
  passed on 1.5.6 and 2.0.1.

## Measurements

Linux x86-64, Intel Xeon Platinum 8573C, CPU 1, DuckDB 2.0.1, one SQL
thread, rustc 1.99.1, locked release builds with opt-level 3, LTO, one
codegen unit and unwinding. This was a shared cloud host. Some engine
sessions overlapped compilation pinned to other CPUs. Outliers are
retained. Values are median milliseconds (minimum–maximum). The last
column gives the median paired percentage change and a percentile 95%
bootstrap interval with 10,000 resamples and seed 215. Negative is
faster. These are exploratory intervals without multiplicity adjustment.

Workers alternated order for two discarded pairs then twelve measured
pairs (ten for state access). SQL used five alternating sessions per
variant with one warmup then three timed runs. Its range and median
cover all 15 runs. Its paired intervals resample the five matched session
medians, so precision is limited. Raw controls never enter those intervals.

| Case | Base | Candidate | Raw | Candidate vs base |
|---|---:|---:|---:|---:|
| warning 0 | 0.06752 (0.06397–6.25) | 0.07555 (0.06878–0.1144) | — | +9.9% [+4.9, +16.4] |
| warning 1 | 0.0238 (0.02377–0.4108) | 0.02435 (0.02424–0.1978) | — | +2.2% [+1.4, +3.1] |
| warning 10 | 0.0285 (0.02842–0.0289) | 0.02446 (0.02426–0.0317) | — | -14.5% [-14.9, -13.4] |
| warning 100 | 0.1102 (0.1065–0.2675) | 0.0246 (0.02426–0.1614) | — | -77.4% [-80.9, -64.9] |
| warning 1000 | 1.253 (1.13–3.534) | 0.02432 (0.02427–0.02747) | — | -98.1% [-98.1, -98.0] |
| warning 10000 | 12.52 (11.35–15.05) | 0.0244 (0.02433–0.02469) | — | -99.8% [-99.8, -99.8] |
| file 0 | 0.05253 (0.04854–0.06157) | 0.05192 (0.04848–0.08813) | — | -1.9% [-4.9, +2.6] |
| file 1 | 0.5885 (0.4699–1.085) | 0.5155 (0.4384–1.161) | — | -17.4% [-28.7, +6.8] |
| file 16 | 10.04 (9.059–43.31) | 9.596 (9.052–11.41) | — | +0.9% [-8.7, +3.9] |
| file 100 | 71.26 (67.69–84.73) | 69.52 (65.45–73.15) | — | -6.3% [-9.8, +1.1] |
| list 32 | 7.285 (6.586–8.429) | 4.034 (3.733–6.88) | — | -45.7% [-47.7, -38.6] |
| list 2048 | 6.639 (6.097–7.378) | 4.824 (4.226–5.882) | — | -28.9% [-31.9, -24.7] |
| list 16384 | 7.859 (6.769–10.4) | 4.805 (4.329–5.577) | — | -38.4% [-39.6, -36.0] |
| list 100000 | 17.02 (15.14–21.51) | 17.7 (15.58–28.57) | — | +1.2% [-3.0, +13.8] |
| union 2048 | 14.43 (12.99–123.6) | 2.853 (2.403–9.37) | — | -81.0% [-82.0, -78.0] |
| arrow checked | 12.58 (10.83–17.21) | 11.49 (10.31–20.9) | 4.262 (3.7–15.14) | -6.9% [-11.4, -2.8] |
| arrow invalid-huge | 3.164 (2.881–3.639) | 3.033 (2.779–4.104) | — | -4.1% [-9.4, +5.4] |
| arrow invalid-interval | 2.771 (2.397–6.91) | 3.149 (2.566–4.258) | — | +7.5% [-4.3, +31.7] |
| groups 1 | 2.891 (2.702–4.043) | 2.994 (2.636–4.59) | — | +4.9% [-10.5, +18.3] |
| groups 1000 | 2.707 (2.485–3.232) | 2.825 (2.512–3.898) | — | +7.5% [-1.7, +20.9] |

| Case | Base | Candidate | Raw | Candidate vs base |
|---|---:|---:|---:|---:|
| nullable BIGINT, map1 (10% NULL) | 11 (10–14) | 12 (10–13) | 11 (10–14) | -7.7% [-15.4, +9.1] |
| nullable BIGINT, map2 (10% NULL) | 13 (11–20) | 13 (11–18) | 12 (11–16) | +0.0% [-14.3, +15.4] |
| non-NULL BIGINT, map1 (control) | 5 (3–9) | 5 (3–8) | 5 (3–7) | +0.0% [-14.3, +20.0] |
| VARCHAR -> BIGINT, short strings | 48 (46–63) | 49 (46–57) | 42 (38–43) | +0.0% [+0.0, +12.8] |
| VARCHAR -> BIGINT, long strings | 52 (45–62) | 54 (43–67) | 44 (39–56) | +3.7% [-13.5, +15.4] |
| VARCHAR -> VARCHAR trim, short | 88 (58–228) | 89 (57–108) | 80 (47–91) | +5.0% [-3.2, +16.4] |
| BIGINT -> [x, x+1, x+2] | 13 (12–21) | 13 (12–16) | 7 (7–11) | +0.0% [-13.3, +0.0] |
| four with NULL, geometric | 17 (16–25) | 17 (15–20) | 8 (7–12) | +0.0% [-10.5, +0.0] |
| four with NULL, raw reserves once | 19 (17–67) | 19 (17–186) | 8 (7–12) | +0.0% [-18.2, +400.0] |

| Case | Base | Candidate | Raw | Candidate vs base |
|---|---:|---:|---:|---:|
| 17-byte reads | 4.314 (4.06–5.082) | 0.1892 (0.1543–0.3807) | — | -95.7% [-96.4, -94.4] |
