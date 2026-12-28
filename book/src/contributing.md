# Contributing

This page describes how to contribute to quack-rs: the test strategy, code standards,
the repository layout and the release policy. The toolchain and the quality gates are
listed in `CONTRIBUTING.md`, linked below. Bug reports, documentation fixes, newly
discovered pitfalls and code are all welcome.

---

## Prerequisites and quality gates

The toolchain list and the quality gates every pull request must pass are kept in
one place, [`CONTRIBUTING.md`](https://github.com/tomtom215/quack-rs/blob/main/CONTRIBUTING.md),
under [Development Prerequisites](https://github.com/tomtom215/quack-rs/blob/main/CONTRIBUTING.md#development-prerequisites)
and [Quality Gates](https://github.com/tomtom215/quack-rs/blob/main/CONTRIBUTING.md#quality-gates).
Each gate there names the CI job in `.github/workflows/ci.yml` that runs it. This page
does not repeat the commands, so they cannot drift apart.

To build the crate and the example extension:

```bash
cargo build
cargo build --release --manifest-path examples/hello-ext/Cargo.toml
```

---

## Test strategy

### Unit tests

Unit tests live in `#[cfg(test)]` modules alongside the code. They test
pure-Rust logic that does not require a live DuckDB instance.

**Important constraint**: `libduckdb-sys` with `features = ["loadable-extension"]`
makes all DuckDB C API functions go through lazy `AtomicPtr` dispatch. These
pointers are only populated when `duckdb_rs_extension_api_init` is called from
within a real DuckDB extension load — or by `testing::InMemoryDb::open()` under
the `bundled-test` / `bundled-test-prebuilt` features. Without one of those,
calling any `duckdb_*` function in a unit test panics ("DuckDB API not
initialized or DuckDB feature omitted"). Put such tests in `crates/quack-rs-tools/tests/ffi_roundtrip.rs`
or its submodules under `crates/quack-rs-tools/tests/ffi_roundtrip/`, which open an `InMemoryDb`.

### Integration tests

`tests/integration_test.rs` contains pure-Rust tests that cross module
boundaries — testing `interval` with `AggregateTestHarness`, verifying `FfiState`
lifecycle, and so on. These still cannot call `duckdb_*` functions.

### Property-based tests

Selected modules include `proptest`-based tests:
- `interval.rs` — overflow edge cases across the full `i32`/`i64` range
- `testing/harness.rs` — sum associativity, identity element for `AggregateState`

### Example-extension tests

`examples/hello-ext/` contains `#[cfg(test)]` unit tests for its pure-Rust logic.
CI also tests it end to end: it builds the `cdylib`, appends the metadata footer
with `append_metadata`, loads it into DuckDB 1.4.4, 1.5.0, 1.5.5, 1.5.6, 2.0.0 and
the latest release, and runs every SQL check in `examples/hello-ext/sql_checks.txt` with
`scripts/check-hello-ext.py`. Gate 7 in `CONTRIBUTING.md` gives the exact commands.

---

## Code standards

### Safety documentation

Every `unsafe` block must have a `// SAFETY:` comment explaining:

1. Which invariant the caller guarantees
2. Why the operation is valid given that invariant

`clippy::undocumented_unsafe_blocks` enforces this in library code (CI treats
it as an error); test code is exempt.

```rust
# struct Ffi { inner: *mut u64 }
# let ffi = Ffi { inner: Box::into_raw(Box::new(0_u64)) };
// SAFETY: `ffi.inner` came from `Box::into_raw` and has not been freed;
// nothing else holds it, so reclaiming and dropping the box is sound.
unsafe { drop(Box::from_raw(ffi.inner)) };
```

### No panics across FFI

A panic must never escape a function DuckDB calls (callbacks and entry
points). The entry point macros, the `*_callback!` macros, the closure-based
builders and `FfiState`'s callbacks run user code under `catch_unwind`; a raw
`unsafe extern "C" fn` passed to a builder is installed as written, with no guard.
Beyond that, library code
uses `Option`/`Result` and `?`, and panics only where its `# Panics` section says
so — `VectorWriter::write_varchar` on a string over 4 GiB, or a builder's
`new(name)` on an interior NUL, which has `try_new(name)` beside it.

### Clippy lint policy

The crate enables the `all`, `pedantic`, `nursery` and `cargo` lint groups, plus
`undocumented_unsafe_blocks` and `allow_attributes_without_reason`. All warnings
are treated as errors in CI. Lints are
suppressed only where they produce false positives for SDK API patterns:

```toml
[lints.clippy]
module_name_repetitions = "allow"  # e.g., AggregateFunctionBuilder
must_use_candidate = "allow"       # builder methods
missing_errors_doc = "allow"       # unsafe extern "C" callbacks
return_self_not_must_use = "allow" # builder pattern
```

### Documentation

Every public item must have a doc comment. Follow these conventions:

- First line: a one-sentence summary, ending with a period
- `# Safety`: mandatory on every `unsafe fn`
- `# Panics`: mandatory if the function can panic
- `# Errors`: mandatory on functions returning `Result`
- `# Example`: encouraged on public types and key methods

---

## Repository structure

`quack-rs` is a two-crate Cargo workspace (`resolver = "3"`, MSRV `1.88.0`) plus
standalone example, benchmark, fuzz, and documentation crates:

| Path | Responsibility |
|------|---------------|
| `src/` (`quack-rs`) | Pure-Rust DuckDB C Extension API SDK — ABI checking (`abi`), entry points (`entry_point`), panic-safe callback macros (`callback`), function/cast/copy/macro/replacement-scan builders (`scalar`, `aggregate`, `table`, `cast`, `copy_function`, `sql_macro`, `replacement_scan`), typed columnar vectors & traits (`vector`, `data_chunk`, `chunk_writer`, `selection_vector`), values & types (`value`, `types`, `datetime`, `interval`), SQL & host APIs (`query`, `database`, `appender`, `profiling`, `task_state`, `log_storage`, `arrow`, `file_system`, `config`, `config_option`, `catalog`, `client_context`, `instance_cache`), security (`secrets`, `tls`, `warning`), and opt-in C API v2 scaffold (`v2`, behind `capi-v2-unstable`). See [`docs/architecture.md`](https://github.com/tomtom215/quack-rs/blob/main/docs/architecture.md) for the complete module table. |
| `crates/quack-rs-tools/` (`quack-rs-tools`) | Companion developer tooling & test utilities — `validate`, `scaffold`, `testing` (`InMemoryDb`, `AggregateTestHarness`, `MockVectorReader`/`MockVectorWriter`, `MockRegistrar`), binaries `append_metadata` and `quack_scaffold`, and the bundled-DuckDB `tests/ffi_roundtrip/` end-to-end suite. |
| `tests/` | Pure-Rust integration tests for `quack-rs`. |
| `examples/hello-ext/` | Reference `cdylib` extension exercising raw C API callbacks end to end. |
| `benches/` | Criterion micro-benchmarks and live DuckDB A/B engine benchmark (`benches/engine/`). |
| `fuzz/` | `cargo-fuzz` targets. |
| `book/` | mdBook documentation source (`quack-rs.com`) and `book/doctest/` harness. |
| `scripts/` | Verification, release-metadata, API-coverage, ABI-table, and site-build scripts. |
| `.github/workflows/` | CI, release, docs, coverage, mutation testing, benchmarks, and source-ASan workflows. |

---

## Releasing

quack-rs uses `libduckdb-sys = ">=1.4.4, <1.20100"` — a bounded range covering the bindings of
DuckDB 1.4.4 through 2.0.x. Every DuckDB from 1.4.4 through 2.0.x loads C API
`v1.2.0` extensions. `libduckdb-sys` numbers DuckDB `vMAJOR.MINOR.PATCH` as
`1.(10000·MAJOR + 100·MINOR + PATCH).N`, so DuckDB 2.0.0 is `1.20000.0` and DuckDB 2.1.0 is
`1.20100.0`, the first release the range excludes. The upper bound exists because the 1.20000
bindings keep the C API names at the crate root only through a re-export that upstream marks
for removal (see [Installation](getting-started/installation.md#adding-quack-rs-to-an-existing-extension)).
The 1.20000+ bindings declare `rust-version` 1.88, matching quack-rs's MSRV.
Before broadening the range to a new DuckDB minor band:

1. Read the DuckDB changelog for C API changes
2. Check the new C API version string (used in `duckdb_rs_extension_api_init`)
3. Update `DUCKDB_API_VERSION` in `src/lib.rs` if the C API version changed
4. Audit all callback signatures against the new `libduckdb-sys` bindings
5. Update the `libduckdb-sys` and `duckdb` version requirements in `Cargo.toml`, in the
   manifests of `examples/hello-ext`, `fuzz`, `book/doctest` and `benches/engine`, and in
   every snippet the documentation shows

Versions follow [Semantic Versioning](https://semver.org/) as Cargo applies it.
While the crate is pre-1.0, a breaking change to the public API bumps the
**minor** version (for example `0.18.x` → `0.19.0`) and is marked **Breaking:** in
`CHANGELOG.md`; see the semantic versioning policy in
[`RELEASING.md`](https://github.com/tomtom215/quack-rs/blob/main/RELEASING.md).

---

## Reporting issues

Use [GitHub Issues](https://github.com/tomtom215/quack-rs/issues). For security
vulnerabilities, see [`SECURITY.md`](https://github.com/tomtom215/quack-rs/blob/main/SECURITY.md)
for responsible disclosure policy.

---

## License

quack-rs is licensed under the [MIT License](https://github.com/tomtom215/quack-rs/blob/main/LICENSE).
Contributions are accepted under the same license. By submitting a pull request,
you agree to license your contribution under MIT.
