# Upgrading from 0.20 to 0.22

`quack-rs` 0.21.0 and 0.22.0 target DuckDB 2.0.1 LTS, split developer tooling into the
companion crate `quack-rs-tools`, raise the MSRV to Rust 1.88.0 (`resolver = "3"`), and
tighten RAII lifetimes, panic containment, and ABI safety.

---

## 1. Split `quack-rs` and `quack-rs-tools`

In 0.21.0, `validate`, `scaffold`, `testing` (`InMemoryDb`, `AggregateTestHarness`,
`MockVectorReader`, `MockVectorWriter`, `MockRegistrar`), and the `append_metadata` /
`quack_scaffold` CLI binaries moved to **`quack-rs-tools`**.

Update `Cargo.toml`:

```toml
[package]
rust-version = "1.88.0"
resolver = "3"

[dependencies]
quack-rs = "0.22"
libduckdb-sys = { version = ">=1.4.4, <1.20100", default-features = false, features = ["loadable-extension"] }

[dev-dependencies]
quack-rs-tools = { version = "0.22", features = ["bundled-test-prebuilt"] }
```

Update test imports from `quack_rs::testing::*` to `quack_rs_tools::testing::*`, and install
CLIs from the tools crate:

```bash
cargo install quack-rs-tools --bin append_metadata
cargo install quack-rs-tools --bin quack_scaffold
```

---

## 2. RAII lifetimes, closing, and `!Send` handles

- **`PreparedStatement<'con>` and `QueryResult<'con>`** borrow `&'con OwnedConnection`
  (raw `unsafe fn` constructors return `'static`).
- **`Appender::close(self)` and `FileHandle::close(self)`** consume `self` and are
  `#[must_use]`.
- **`Appender::row`** passes `&mut RowWriter<'_>` and rejects re-entrant lifecycle calls
  (`end_row`, `flush`, `clear`, nested `row`, `append_chunk`, `add_column`, `clear_columns`).
- **`FileOpenOptions::write_create()`** was removed because DuckDB's `DUCKDB_FILE_FLAG_CREATE_NEW`
  is exclusive-create (`O_EXCL`), not truncate; choose `write_no_truncate()`,
  `write_create_new()`, or `write_append()`.
- **`ClientContext` and `FileHandle<'_>` are `!Send`** (0.21 removed `Send` from
  `ClientContext`; 0.22 removed `Send` from `FileHandle` because non-local VFS handles may
  retain `ClientContext`). If your callback opens a local file you know is safe to transfer
  across DuckDB callback invocations (e.g., COPY `bind` -> `sink` -> `finalize`), wrap
  `FileHandle<'static>` in your own `struct SendFileHandle(FileHandle<'static>)` with an
  explicit `unsafe impl Send`.
- **`FileHandle::read_to_end_limit`** lets you cap untrusted reads cleanly with an explicit
  byte limit without over-allocating on small files.

---

## 3. DuckDB 2.0 features & C API v2

- Enable `features = ["duckdb-2-0"]` on `quack-rs` for DuckDB 2.0 C API v1 additions
  (548-slot table, `parse_table_names`, `TypeId::TimestampTzNs`, `IntervalComparison`).
- Enable `features = ["capi-v2-unstable"]` (additive; does not imply `duckdb-2-0`) to try
  DuckDB 2.0's opt-in C API v2 entry point (`quack_rs::v2`, `v2_entry_point!`, stamped
  `C_STRUCT_UNSTABLE`). Note that `DUCKDB_V2_ERROR` is a `#[repr(transparent)]` newtype
  around `u32` (with associated constants such as `DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API`)
  for strict C-ABI soundness.

---

## 4. Stricter validation & safety guards

- **Builders:** Registration rejects conflicting typed and raw state, duplicate named
  parameters, empty COPY names, `global_init` on read-only (`copy_from`) COPY formats,
  empty `UNION` member names `""`, and case-insensitive duplicate SQL macro parameters.
- **`BIT` writes:** `try_write_bit` and `MockVectorWriter::write_bit` require a canonical
  padding byte (`0..=7`), at least one data byte, and set high padding bits (e.g.
  `[5, 0xff]` for `'111'::BIT`).
- **`MockVectorWriter` / `MockRegistrar`:** `write_decimal` checks `width` (`1..=38`) and
  `|unscaled| < 10^width`; `MockRegistrar::has_*` predicates are case-insensitive and
  duplicate cast registrations are rejected.
- **`VectorReader::as_slice` / `as_slice_uninit`:** Calling `as_slice` requires every slot
  in `0..len` (including NULL rows) to be initialized; use `as_slice_uninit::<T>()` when
  reading raw chunks that may contain NULLs.
