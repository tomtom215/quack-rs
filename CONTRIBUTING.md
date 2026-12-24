<!-- SPDX-License-Identifier: MIT -->
<!-- Copyright 2026 Tom F. <tomf@tomtomtech.net> (https://github.com/tomtom215) -->

# Contributing to quack-rs

Thank you for contributing! Please read this document before opening a PR.

Everyone taking part is expected to follow the
[Code of Conduct](CODE_OF_CONDUCT.md).

## Table of Contents

- [Development Prerequisites](#development-prerequisites)
- [Building](#building)
- [Coding Standards](#coding-standards)
- [Quality Gates](#quality-gates)
- [Test Strategy](#test-strategy)
- [Mutation Testing](#mutation-testing)
- [Code Standards](#code-standards)
- [Repository Structure](#repository-structure)
- [PR Checklist](#pr-checklist)
- [Releasing](#releasing)

---

## Development Prerequisites

| Tool | Version | Purpose |
|------|---------|---------|
| Rust | the exact release `rust-toolchain.toml` pins (1.99.1); rustup installs it on first use | Compiler (see [The Rust toolchain](#the-rust-toolchain)) |
| Rust 1.88.0 toolchain | `rustup toolchain install 1.88.0` | MSRV check (gate 6) |
| `rustfmt`, `clippy` | the pinned release (`rust-toolchain.toml` lists both components) | Formatting and linting (gates 3, 4) |
| Python 3 | 3.11 or later (two scripts use `tomllib`) | `scripts/*.py`, including the live extension check (gates 5b, 7) |
| DuckDB CLI | Use `scripts/duckdb-version-from-lock.sh` for the checkout. The compatibility matrix starts at 1.4.4. | Live extension testing (gate 7, required) |
| libduckdb shared library | Decode the root and book locks separately with `scripts/duckdb-version-from-lock.sh [path/to/Cargo.lock]` | End-to-end tests and book doctests (gate 2c) |
| `cargo-deny` | 0.22.1 (the version CI installs; needs Rust 1.95) | License and advisory checks (gate 8) |
| `cargo-mutants` | 27.1.0 (the version CI installs) | Mutation testing (gate 9) |
| `mdbook` | the version in `book/mdbook-version` | Building the book (only for book changes) |
| `typos`, `taplo`, `cargo-machete`, `actionlint` | 1.46.0, 0.10.0, 0.9.2, 1.7.12 (the release binaries CI downloads) | Spelling, TOML style, unused dependencies, workflow lint (gate 8b; optional locally) |

Install the Rust toolchain via [rustup](https://rustup.rs/). `cargo-msrv` is not
needed: the MSRV is checked by compiling with the pinned 1.88.0 toolchain.

**DuckDB 2.0's CLI changes its output when it thinks an AI agent is driving
it.** With `AI_AGENT` or `CLAUDECODE` set in the environment and stdout not a
terminal, the 2.0.0 CLI prints `duckdb agent mode on: ...` and renders results
as a Markdown table with column types (`| answer:INTEGER |`) instead of its
default box layout. Anything that parses the CLI's output must choose a
format: `-csv` or `-json` (both work on every DuckDB, and override agent
mode), or `-no-agent`, which turns it off but exists only in the 2.0 CLI
(1.5.6 exits with "Unrecognized option '-no-agent'"). The scripts here that
read query results (`scripts/check-hello-ext.py`, the CI probes) pass `-csv`;
GitHub's runners set neither variable.

Install DuckDB with `scripts/fetch-duckdb.sh` (no system package manager
needed; the script fetches the linux-amd64 build). CI's `extension-load` job exercises **v1.4.4, v1.5.0, v1.5.5, v1.5.6,
v2.0.0, v2.0.1 and `latest`** — the floor, the 1.5 floor, the newest 1.5 releases, the
2.0 releases, and an early-warning signal for a release not yet pinned
(the lock decoder selects the development release), while `test-older-engines` and `extension-load`
continue to verify DuckDB 1.4.x and 1.5.x builds as well. Fetch the CLI of the
release you develop against:

```bash
scripts/fetch-duckdb.sh "$(scripts/duckdb-version-from-lock.sh)" cli /tmp
/tmp/duckdb --version
```

DuckDB renamed its release assets in v2.0.0 (`duckdb_cli-<platform>.zip` and
`libduckdb-<platform>.zip` up to 1.5.6; `duckdb-cli-<platform>.tar.gz` and
`duckdb-shared-libs-<platform>.tar.gz` from 2.0.0), and the script picks the
right one.

---

## Building

```bash
# Build the library
cargo build

# Build in release mode (enables LTO + strip)
cargo build --release

# Build the hello-ext example extension
cargo build --release --manifest-path examples/hello-ext/Cargo.toml
```

### The book

The book at [quack-rs.com](https://quack-rs.com/) is versioned. `/` is the
latest release, `/vX.Y/` is each supported release line built from its newest
tag, and `/dev/` is `main`. A version menu sits in the menu bar of every page,
and pages outside the latest release carry a banner saying which version they
describe. `scripts/build-versioned-site.py` builds the site and documents the
layout. CI's `book` job runs it on every pull request, and `docs.yml` deploys
it.

So a change to `book/src/` is visible at `/dev/` once merged and at `/` once
released. Preview the whole site locally (needs the release tags,
`git fetch --tags`):

```bash
python3 scripts/build-api-docs.py
python3 scripts/build-versioned-site.py --out target/site --dev-api target/doc
python3 -m http.server -d target/site 8000   # http://localhost:8000/dev/
```

For a quick look at the current book alone, `mdbook build` (the version in
`book/mdbook-version`) writes it to `book/book/`.

---

## Coding Standards

### Every file starts with the SPDX header

```rust
// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!
```

Markdown / TOML / YAML files use the appropriate comment syntax.

### 500-line maximum per file

Source files (`.rs`) should generally stay under 500 lines. If your implementation
is growing beyond this limit, consider splitting it into focused sub-modules with
a thin `mod.rs` that only re-exports. Some files exceed this guideline where
splitting would harm cohesion.

### Thin `mod.rs` files

`mod.rs` files should primarily contain `mod` declarations and `pub use`
re-exports. Shared types that are tightly coupled to a module's children
may live in the parent `mod.rs` when splitting them out would add indirection
without value.

### No `unwrap()` in library code

Use `?`, `map_err`, `ok_or_else`, or explicit `match`. `expect()` is also
forbidden unless the message explains an invariant that is *impossible* to
violate at runtime (documented with `// SAFETY:` style comment), or the panic
is the function's documented contract: a `# Panics` section states it and a
fallible alternative exists (the builders' `new(name)` panics on an interior
NUL; `try_new(name)` returns the error instead).

---

## Quality Gates

This is the canonical list of quality gates; the README and the book link here.
**All of the following must pass before merging any pull request.** Each one
mirrors a job in `.github/workflows/ci.yml` (job names in brackets).

```bash
# 1. Tests — zero failures [test]. `--all-targets` covers the unit tests,
#    tests/integration_test.rs, examples and benches, but NOT doctests (2b).
cargo test --workspace --all-targets

# 2. Feature-gated code — the `duckdb-1-5*` modules compile only with a feature
#    [test-duckdb-1-5]
cargo test -p quack-rs --all-targets --features duckdb-1-5-4

# 2b. Doctests — `--all-targets` does NOT include them, so they need their own
#     run. For an SDK the rustdoc examples are part of the product. [test]
cargo test --workspace --doc --features duckdb-2-0

# 2c. End-to-end tests and the book's code blocks, against a real libduckdb
#     [test-bundled-prebuilt]. Download the libduckdb release that matches
#     Cargo.lock (`scripts/duckdb-version-from-lock.sh` prints its tag) into
#     $DUCKDB_LIB_DIR; on linux-amd64:
#       scripts/fetch-duckdb.sh "$(scripts/duckdb-version-from-lock.sh)" lib "$DUCKDB_LIB_DIR"
export DUCKDB_LIB_DIR=/path/to/libduckdb LD_LIBRARY_PATH=/path/to/libduckdb
cargo test -p quack-rs-tools --all-targets --features bundled-test-prebuilt,duckdb-2-0
book_tag=$(scripts/duckdb-version-from-lock.sh book/doctest/Cargo.lock)
if [ "$book_tag" != "$(scripts/duckdb-version-from-lock.sh)" ]; then
    export DUCKDB_LIB_DIR="$(mktemp -d)"
    export LD_LIBRARY_PATH="$DUCKDB_LIB_DIR"
    scripts/fetch-duckdb.sh "$book_tag" lib "$DUCKDB_LIB_DIR"
fi
cargo test --doc --manifest-path book/doctest/Cargo.toml   # every Rust block in book/src and README.md

# 3. Linting — zero warnings (warnings are treated as errors) [clippy, test-duckdb-1-5]
cargo clippy --workspace --all-targets -- -D warnings
cargo clippy -p quack-rs --all-targets --features duckdb-1-5-4 -- -D warnings

# 4. Formatting [fmt]
cargo fmt --all -- --check

# 5. Documentation — zero broken links or missing docs, with and without
#    the feature-gated modules [doc]
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
RUSTDOCFLAGS="-D warnings" python3 scripts/build-api-docs.py

# 5b. The book's changelog page is GENERATED from CHANGELOG.md. Edit
#     CHANGELOG.md, then regenerate. CI runs the `--check` form and fails if
#     the two differ. [doc]
scripts/sync-book-changelog.py
scripts/sync-book-changelog.py --check

# 6. MSRV — must compile on Rust 1.88.0 [msrv] with the locked workspace
#    dependencies. `+1.88.0` is required because `rust-toolchain.toml` pins a
#    newer compiler.
cargo +1.88.0 check --workspace --locked
cargo +1.88.0 check -p quack-rs --all-features --locked

# 7. Live extension test — build hello-ext, append the metadata footer, then
#    run every documented SQL check (examples/hello-ext/sql_checks.txt, 32
#    statements) in the DuckDB CLI. [extension-load: DuckDB 1.4.4, 1.5.0,
#    1.5.5, 1.5.6, 2.0.0, 2.0.1 and the latest release]
cargo build --release --manifest-path examples/hello-ext/Cargo.toml
cargo run -p quack-rs-tools --bin append_metadata -- \
    examples/hello-ext/target/release/libhello_ext.so \
    /tmp/hello_ext.duckdb_extension \
    --abi-type C_STRUCT --extension-version v0.1.0 \
    --duckdb-version v1.2.0 --platform linux_amd64
python3 scripts/check-hello-ext.py --duckdb /tmp/duckdb \
    --extension /tmp/hello_ext.duckdb_extension
# → 36/36 checks pass with the extension loaded

# 7b. The example extension's own tests and lints [example-check]
cargo test --manifest-path examples/hello-ext/Cargo.toml
cargo clippy --manifest-path examples/hello-ext/Cargo.toml --all-targets -- -D warnings

# 8. Supply chain — license policy and advisories [security]. The example and
#    CI-only crates have their own policy file (deny.toml's license rules
#    cannot hold for them; see its header).
cargo deny check
for m in examples/hello-ext fuzz book/doctest; do
    cargo deny --manifest-path "$m/Cargo.toml" --config deny.ci-crates.toml check
done

# 8b. Hygiene and workflow lint [hygiene, workflow-lint]: spelling (typos.toml),
#     TOML style (.taplo.toml), unused dependencies, and the workflow files
#     (actionlint runs shellcheck on every `run:` block when it is installed).
typos
taplo fmt --check && taplo lint
cargo machete --with-metadata
actionlint
```

```bash
# 9. Mutation testing — zero surviving mutants in changed files
#    (`.github/workflows/mutants.yml`, a separate workflow)
cargo mutants --workspace --file <changed-files>
```

CI sets `RUSTFLAGS="-D warnings"` for every job, so a compiler warning anywhere
fails the build. CI runs these checks on every pull request to `main` (and to a `claude/**`
branch, for stacked pull requests), on pushes to `main`, weekly, and as the release's gate, together with jobs that
have no single local command: the other test operating systems, older DuckDB
engines (`test-older-engines`), WASM, Miri, sanitizers, semver checks, the
scaffold and ABI-guard end-to-end tests, the book build and its link check,
and several consistency scripts under `scripts/`. Coverage and mutation testing
run in separate workflows.

### Updating GitHub Actions

After reviewing a workflow pin update, run `python3 scripts/check-action-pins.py --sync`
to copy shared pins into the scaffold. Review the diff and run the command again
without `--sync` to check it. Conflicting workflow pins must be resolved first.
Actions used only by the scaffold or only by this repository are left alone.

## The Rust toolchain

`rust-toolchain.toml` pins one exact stable release (`channel = "1.99.1"`).
rustup reads it, so a plain `cargo` here uses that release, and every CI job
that is not about another toolchain installs the same one; the release
workflow packages and publishes with it. `scripts/check-toolchain-pin.py` (in
the `doc` job) fails when a workflow names any other toolchain outside the
informational jobs. The reason: CI runs with `-D warnings` and clippy's
`pedantic`, `nursery` and `cargo` groups, so a floating `stable` let every Rust
release (one every six weeks) change rustc, rustfmt and clippy under every job
at once, with no change in this repository; 1.99.0's `clippy::assert_is_empty`
did exactly that (AUDIT.md 12.7).

The exceptions are the MSRV job (`cargo +1.88.0`), the jobs that need nightly
(Miri, the sanitizers, the fuzzer), and three informational jobs that look
ahead without blocking: `latest-stable` (the current stable: `fmt`, clippy on
both feature sets, rustdoc, the library tests), `clippy-beta` and `nightly`.
They run on every pull request and on the weekly schedule.

Move the pin by a pull request of its own, when `latest-stable` shows a newer
stable:

1. Check that the release exists: `rustup toolchain install X.Y.Z` (or read
   `https://static.rust-lang.org/dist/channel-rust-X.Y.Z.toml`).
2. Change `channel` in `rust-toolchain.toml` and every `toolchain: <old>` in
   `.github/workflows/*.yml`; `python3 scripts/check-toolchain-pin.py` lists
   any you missed.
3. Run the quality gates above (plain `cargo` now uses the new release) and fix
   what new lints and warnings report, in the same pull request.

The MSRV (`rust-version`, 1.88.0) is a separate decision with its own rules
(RELEASING.md, "Semantic versioning policy").

---

## Test Strategy

### Unit tests

Unit tests live in `#[cfg(test)]` modules alongside the code. They test
pure-Rust logic that does not require a live DuckDB instance.

**Constraint**: `libduckdb-sys` with `features = ["loadable-extension"]` makes
every DuckDB C API function go through lazy `AtomicPtr` dispatch. These pointers
are only initialized when `duckdb_rs_extension_api_init` is called from within a
real DuckDB extension load — or by `testing::InMemoryDb::open()` under the
`bundled-test` / `bundled-test-prebuilt` features. Without one of those, calling
any DuckDB API function in a unit test panics ("DuckDB API not initialized").
Put such tests in `crates/quack-rs-tools/tests/ffi_roundtrip.rs` (below).

### Integration tests (`tests/integration_test.rs`)

Pure-Rust tests that cross module boundaries — e.g., testing `interval` with
`AggregateTestHarness`, or verifying `FfiState` lifecycle across module boundaries.
These do not call `duckdb_*` functions.

### End-to-end tests (`crates/quack-rs-tools/tests/ffi_roundtrip.rs` and its submodules)

Every test here opens a real in-memory DuckDB through `InMemoryDb`, registers a
function built with quack-rs, runs SQL and checks the answer. Requires
`-p quack-rs-tools --features bundled-test-prebuilt,duckdb-2-0` (with `DUCKDB_LIB_DIR` or
`DUCKDB_DOWNLOAD_LIB=1`) or `bundled-test`. CI's `asan` job (AddressSanitizer
with its LeakSanitizer on) runs exactly this target (`--test ffi_roundtrip`), so new
end-to-end tests belong in it — as a submodule declared with
`#[path = "ffi_roundtrip/<name>.rs"] mod <name>;` when the root file would
otherwise grow further. Know what those runs cannot see (next section).

### What the sanitizer and valgrind runs can and cannot see

CI's `asan` job (AddressSanitizer, with its LeakSanitizer on), like a
local valgrind run of the end-to-end suite, use the **release** libduckdb: the
same prebuilt library `test-bundled-prebuilt` links. That library carries its
own copy of jemalloc (it exports 769 `duckdb_je_*` symbols at v1.5.6 and 768
at v2.0.0, and defines no `malloc` or `free` of its own), and DuckDB's
`Allocator` takes vector data buffers, LIST entry arrays and string heaps from
it. Neither valgrind nor AddressSanitizer tracks the blocks jemalloc hands out,
so **an out-of-bounds or use-after-free write into a vector's data buffer or a
LIST's entry array is invisible to all of these runs**: the stale writes into a
LIST entry array of the `ListBuilder` regression found before 0.20.0 drew no
report under valgrind.

What they do catch: errors in memory the Rust side allocates (Rust's heap,
boxed aggregate states, the bind and init data quack-rs owns), and in what
DuckDB allocates through C++ `new` and `malloc`, which includes validity masks
(an out-of-bounds validity write *is* reported) and the objects behind its
handles, so LeakSanitizer still sees a handle that is never destroyed. A clean
sanitizer or valgrind run therefore says nothing about the pointer arithmetic
into vector buffers; the end-to-end tests' answers, and Miri for the pure-Rust
paths, are what cover it.

The separate weekly `asan-source.yml` job builds DuckDB from source on Linux.
Nightly Rust enables AddressSanitizer with leak detection. The locked `cc`
crate forwards the address flag to the C dispatch shim and DuckDB C++ code.
The job checks verbose compiler output and the test binary's ASan and LSan
symbols before running the live suite. Frame pointers help diagnostics.
They do not enable instrumentation. The bundled build uses `cc` rather than
CMake. This job makes no UBSan, allocator or complete buffer coverage claim.

### Property-based tests

Selected modules include `proptest`-based tests for mathematical properties:
- `interval.rs` — overflow edge cases across the full `i32`/`i64` range
- `testing/harness.rs` — sum associativity, identity element for `AggregateState`

### Example-extension tests (`examples/hello-ext/`)

The `hello-ext` example compiles as a `cdylib` and contains `#[cfg(test)]` unit
tests for all pure-Rust logic (`count_words`, `first_word`, `parse_varchar_to_int`,
aggregate state transitions). **Full end-to-end testing against a live DuckDB is
required** — not left to consumers. This means building the `.so`, appending the extension
metadata footer with `append_metadata`, and running every SQL check in
`examples/hello-ext/sql_checks.txt` (34 numbered checks, 36 statements) with
`scripts/check-hello-ext.py`. The script also fails if the statements in
`examples/hello-ext/README.md` drift from that file. CI's `extension-load` job runs it
against DuckDB 1.4.4, 1.5.0, 1.5.5, 1.5.6, 2.0.0, 2.0.1 and the latest release. Gate 7 under
[Quality Gates](#quality-gates) gives the exact commands.

### Mutation testing

Mutation testing verifies that your tests actually detect code changes. A mutant
is a small, deliberate modification to the source (e.g., replacing `+` with `-`,
flipping a boolean, returning a default value). If a mutant compiles and all
tests still pass, the test suite has a gap.

```bash
# Install cargo-mutants
cargo install cargo-mutants

# Run mutation tests on all library source
cargo mutants --workspace

# Run on a specific file
cargo mutants --workspace --file src/interval.rs

# List mutants without running (dry-run)
cargo mutants --workspace --list
```

Configuration is in `.cargo/mutants.toml` — the one place cargo-mutants reads it
from without `--config`.

Both mutation jobs cover `src/` and `crates/quack-rs-tools/src/`. Run
`python3 scripts/test-workspace-quality.py mutations` to check selection
and verify that both packages catch a seeded behavioral change.

On a pull request, `mutants.yml` mutates the whole of every changed source file,
split over eight jobs (`--shard k/8 --sharding round-robin`); the job named
"Mutation Testing (incremental)" is the one that fails if any shard does. One
shard locally: `cargo mutants --workspace --file <path> --shard 0/8 --sharding round-robin`.
A pull request that changes a hundred files generates over a thousand mutants,
about twenty seconds each: a shard of one-eighth fits the 60-minute limit, one
job for all of them did not.

**Public API policy.** Run `python3 scripts/check-public-api.py` with
cargo-semver-checks 0.51.0. The required check compares each crate with its
latest published release at default features and each stable DuckDB tier
through `duckdb-2-0`. The tools comparison also includes the shared live
testing API exposed by both bundled modes. The experimental `capi-v2-unstable`
surface can change outside semver and remains in compile and mutation tests.
A missing baseline fails the comparison. A breaking version bump permits
breaks and is reported alongside an informational patch comparison with main.

**What the gate cannot see.** cargo-mutants 27.1.0 generates no mutants inside
the body of an `unsafe fn` (free, associated, `const`, trait-default and
`unsafe extern "C"` alike; it does mutate a safe function that holds `unsafe`
blocks), never mutates integer literals (`base.add(8)`, `>> 6`, `& 63`, `* 16`
have no mutants even in a visible function), and cannot look into a macro body.
In this crate that is the pointer arithmetic: by a heuristic count
(`scripts/mutants-expose-unsafe.py` strips comments and strings and matches
braces), 506 `unsafe fn`s hold 5,127 of 22,898 non-test source lines (22.4%),
among them most of `VectorReader`, `VectorWriter`, `ListBuilder`, the Arrow
layout walker and `FfiState`'s callbacks. So a "0 missed" result covers the 2,493
mutants cargo-mutants lists with this repository's configuration (3,748 with
`--no-config`), not those lines. The live suite and the sanitizer jobs
([above](#what-the-sanitizer-and-valgrind-runs-can-and-cannot-see)) are what
stand behind them.

To mutate them in an audit, run `scripts/mutants-expose-unsafe.py` on a copy of
the tree: it drops the `unsafe` keyword from signatures (the crate denies
`unsafe_op_in_unsafe_fn`, so the copy still compiles) and, with `--literals`,
turns the integer operands of pointer arithmetic into expressions cargo-mutants
can flip. On `src/vector/reader.rs` and `writer.rs` the mutant list goes from 6
to 192 (344 with literals). The script's header gives the commands. It is not
run in CI. Moving such arithmetic into small safe functions over integers and
slices (`stride_offset(idx, width)`, `validity_bit(words, idx)`) makes it both
mutable and checkable by Miri, and is the better fix where a function allows it.

### Test naming convention

Tests follow the pattern: `{component}_{scenario}_{expected_outcome}`

Examples from the suite:
- `harness_combine_propagates_config` (`tests/integration_test.rs`)
- `extension_error_message_preserved` (`tests/integration_test.rs`)
- `default_null_handling_does_not_propagate_nulls_for_scalar_functions`
  (`tests/ffi_roundtrip.rs`)

---

## Code Standards

### Safety documentation

Every `unsafe` block must have a `// SAFETY:` comment that explains:
1. Which invariant the caller guarantees
2. Why the operation is valid given that invariant

`clippy::undocumented_unsafe_blocks` enforces this in library code (CI treats
it as an error); test code is exempt.

Example:
```rust
// SAFETY: `ffi.inner` came from `Box::into_raw` and has not been freed;
// nothing else holds it, so reclaiming and dropping the box is sound.
unsafe { drop(Box::from_raw(ffi.inner)) };
```

### No panics across FFI

`unwrap()`, `expect()`, and `panic!()` are forbidden inside any function that
may be called by DuckDB (callbacks and entry points). Use `Option`/`Result` and
the `?` operator throughout. See `entry_point::init_extension` for the canonical
pattern.

### Clippy lint policy

The crate enables `pedantic`, `nursery`, and `cargo` lint groups. Specific lints
are suppressed only where they produce false positives for SDK API patterns:

```toml
[lints.clippy]
module_name_repetitions = "allow"  # e.g., AggregateFunctionBuilder
must_use_candidate = "allow"       # builder methods
missing_errors_doc = "allow"       # unsafe extern "C" callbacks
return_self_not_must_use = "allow" # builder pattern
```

All other warnings are errors in CI.

### Documentation

Every public item must have a doc comment. Private items with non-obvious
semantics should also be documented. Doc comments follow these conventions:

- First line: a one-sentence summary, ending with a period
- `# Safety`: mandatory on every `unsafe fn`
- `# Panics`: mandatory if the function can panic in any reachable code path
- `# Errors`: mandatory on functions returning `Result`
- `# Example`: encouraged on public types and key methods

---

## Repository Structure

`quack-rs` is a two-crate Cargo workspace (`resolver = "3"`, MSRV `1.88.0`) plus
standalone example, benchmark, fuzz, and documentation crates:

| Path | Responsibility |
|------|---------------|
| `src/` (`quack-rs`) | Pure-Rust DuckDB C Extension API SDK — ABI checking (`abi`), entry points (`entry_point`), panic-safe callback macros (`callback`), function/cast/copy/macro/replacement-scan builders (`scalar`, `aggregate`, `table`, `cast`, `copy_function`, `sql_macro`, `replacement_scan`), typed columnar vectors & traits (`vector`, `data_chunk`, `chunk_writer`, `selection_vector`), values & types (`value`, `types`, `datetime`, `interval`), SQL & host APIs (`query`, `database`, `appender`, `profiling`, `task_state`, `log_storage`, `arrow`, `file_system`, `config`, `config_option`, `catalog`, `client_context`, `instance_cache`), security (`secrets`, `tls`, `warning`), and opt-in C API v2 scaffold (`v2`, behind `capi-v2-unstable`). See [`docs/architecture.md`](docs/architecture.md) for the complete module table. |
| `crates/quack-rs-tools/` (`quack-rs-tools`) | Companion developer tooling & test utilities — `validate` (`description.yml` YAML 1.1 parser, SPDX, semver, extension/function names, platforms, release profile), `scaffold` (project generator), `testing` (`InMemoryDb`, `AggregateTestHarness`, `MockVectorReader`/`MockVectorWriter`, `MockRegistrar`), and binaries `append_metadata` and `quack_scaffold`. Also houses the bundled-DuckDB `tests/ffi_roundtrip/` end-to-end suite. |
| `tests/` | Pure-Rust integration tests for `quack-rs` (`integration_test.rs`, `entry_point_expansion.rs`, `entry_point_lint.rs`, `build_script_env.rs`, `secret_zeroize.rs`, `secret_memory_scan.rs`). |
| `examples/hello-ext/` | Reference `cdylib` extension exercising raw C API callbacks end to end against DuckDB CLIs. |
| `benches/` | Criterion micro-benchmarks (`interval_bench.rs`) and live DuckDB A/B extension benchmark (`benches/engine/`). |
| `fuzz/` | `cargo-fuzz` targets (`description_yml`, `string_view`, `value_render`, `append_metadata`, …). |
| `book/` | mdBook documentation source (`quack-rs.com`) and `book/doctest/` harness. |
| `scripts/` | Verification, release-metadata, API-coverage, ABI-table, and site-build scripts. |
| `.github/workflows/` | CI, release, docs, coverage, mutation testing, benchmarks, and source-ASan workflows (see [`.github/workflows/README.md`](.github/workflows/README.md)). |

---

## PR Checklist

- [ ] SPDX header on every new file
- [ ] New or split files follow the 500-line guideline (exceed it only where splitting would harm cohesion)
- [ ] `cargo fmt` passes
- [ ] `cargo clippy --workspace --all-targets -- -D warnings` passes
- [ ] `cargo test --workspace --all-targets` passes
- [ ] `cargo doc --workspace --no-deps` passes without warnings
- [ ] New public types/functions have doc comments
- [ ] New code has tests
- [ ] All `unsafe` blocks have a `// SAFETY:` comment
- [ ] `CHANGELOG.md` updated under `[Unreleased]` (for user-facing changes)
- [ ] Book (`book/src/`) updated if the change affects extension authors
- [ ] New FFI pitfall discovered → added to `LESSONS.md` and `book/src/reference/pitfalls.md`
- [ ] `cargo mutants --workspace --file <changed-files>` shows zero surviving mutants for changed files

---

## Releasing

This crate supports `libduckdb-sys = ">=1.4.4, <1.20100"` (the bindings of DuckDB 1.4.4
through 2.0.x). Every DuckDB from 1.4.4 through 2.0.0 loads C API `v1.2.0` extensions.
`libduckdb-sys` encodes DuckDB `vMAJOR.MINOR.PATCH` as `1.(10000·MAJOR + 100·MINOR + PATCH).N`,
so DuckDB 2.0.0 is 1.20000.0 and DuckDB 2.1.0 will be 1.20100.0; the bound admits the first
and stops before the second. The 1.20000.x+ releases (1.20000.0 on 2026-10-22, 1.20000.1 on 2026-10-28, and
1.20001.0 for DuckDB v2.0.1) declare `rust-version` 1.88, matching quack-rs's
`1.88.0` MSRV (`resolver = "3"`).

**Why there is an upper bound.** 1.20000.x keeps the root-level names quack-rs and its
exported macros use (`libduckdb_sys::duckdb_connection`, ...) behind the default feature
`capi-v1`, beside a `// TODO: Remove in the future`. With only that re-export deleted from a
copy of 1.20000.1, quack-rs failed with 214 compile errors (the eighth review reproduced
it). Without an upper bound, the day a later binding drops it, every new project resolves to
bindings this crate cannot build against. Published releases cannot be narrowed after the
fact, which is why the bound is on the newest release and is widened deliberately.

**Widening the bound for a new DuckDB minor** (a patch release of quack-rs):

1. Read the DuckDB release notes and the C API diff (`duckdb.h`, `duckdb_extension.h`):
   `scripts/check-abi-table.py` and `scripts/check-api-coverage.py` report new slots.
2. Resolve the new bindings (`cargo update -p duckdb --precise <version>` and
   `-p libduckdb-sys --precise <version>`) in a copy and run the whole suite against the new
   engine, as the `test-duckdb-2-0` job does for 2.0. Check specifically that the root-level
   re-exports still exist (`cargo check` is enough to tell).
3. Add the release to `KNOWN_LAYOUTS` / `PREFIX_LAYOUTS` in `src/abi.rs` if its slot count
   differs (the abi-table job derives them), and to the `extension-load` and older-engine
   matrices.
4. Update the `libduckdb-sys` and `duckdb` requirements in `Cargo.toml` and in every
   manifest and document that repeats them (`git grep '<1.20100'`; a test compares them).
5. Update `DUCKDB_API_VERSION` in `src/lib.rs` if the C API version changed.

Versions follow [Semantic Versioning](https://semver.org/) as Cargo applies it.
While the crate is pre-1.0, a breaking change to the public API bumps the
**minor** version (`0.17.x` → `0.18.0`) and is marked **Breaking:** in
`CHANGELOG.md`; see the semantic versioning policy in
[`RELEASING.md`](RELEASING.md).
