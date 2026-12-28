# `quack-rs-tools`

Companion developer-tooling, testing, scaffolding, metadata-stamping, and validation crate for [`quack-rs`](https://crates.io/crates/quack-rs) DuckDB loadable extensions.

## What is included

- **`testing`** — Pure-Rust unit-test harnesses (`MockVectorReader`, `MockVectorWriter`, `MockRegistrar`, `AggregateTestHarness`) plus optional in-process DuckDB testing (`InMemoryDb` behind `bundled-test` or `bundled-test-prebuilt`).
- **`scaffold`** — Project generator for new DuckDB community extensions, including `Cargo.toml`, `Makefile`, `description.yml`, `SQLLogicTest` files, and DuckDB 1.5 / 2.0 / C API v2 templates.
- **`validate`** — Offline validators for DuckDB Community Extension `description.yml` manifests, SPDX license expressions, semantic versions, extension names, and release-readiness checks.
- **`append_metadata`** — Library and CLI for stamping DuckDB's 512-byte extension metadata footer (`C_STRUCT`, `C_STRUCT_UNSTABLE`, `CPP`) onto compiled `.duckdb_extension` binaries, inspecting existing footers (`--dump`), and checking exported entry-point symbols.

## Installation

### As a `[dev-dependencies]` test harness

```toml
[dependencies]
quack-rs = "0.22"

[dev-dependencies]
quack-rs-tools = "0.22"
```

Enable `bundled-test-prebuilt` (recommended with `DUCKDB_LIB_DIR` or `DUCKDB_DOWNLOAD_LIB=1`) or `bundled-test` to use `quack_rs_tools::testing::InMemoryDb`:

```toml
[dev-dependencies]
quack-rs-tools = { version = "0.22", features = ["bundled-test-prebuilt"] }
```

### Installing the CLIs

```bash
cargo install quack-rs-tools --locked
```

This installs two binaries:

- `quack_scaffold` — scaffold a new DuckDB Rust extension project (including `--duckdb-2-0` and `--capi-v2-unstable` flags).
- `append_metadata` — stamp or inspect a compiled `.duckdb_extension` binary's 512-byte metadata footer.

## Feature flags

| Feature | Purpose |
|---|---|
| `bundled-test-prebuilt` | Enables `testing::InMemoryDb` against a pre-built `libduckdb` (`DUCKDB_LIB_DIR` or `DUCKDB_DOWNLOAD_LIB=1`). |
| `bundled-test` | Enables `testing::InMemoryDb` by compiling DuckDB from C++ source (`duckdb/bundled`). |
| `duckdb-1-5`, `duckdb-1-5-3`, `duckdb-1-5-4`, `duckdb-2-0`, `capi-v2-unstable` | Forwards the matching `quack-rs` feature so `MockRegistrar` and `InMemoryDb` match your extension's feature set. |

## Documentation

- [quack-rs Book](https://tomtom215.github.io/quack-rs/)
- [API Reference on docs.rs](https://docs.rs/quack-rs-tools)
- [Repository & Changelog](https://github.com/tomtom215/quack-rs)

## License

MIT — see [LICENSE](../../LICENSE).
