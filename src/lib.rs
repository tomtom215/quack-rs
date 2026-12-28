// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! A Rust SDK for building `DuckDB` loadable extensions on the `DuckDB` C Extension API.
//!
//! ## Overview
//!
//! `quack-rs` encapsulates the hard-won FFI knowledge required to build `DuckDB`
//! community extensions in Rust. It provides:
//!
//! - A correct, panic-free entry point helper via the [`entry_point`](mod@entry_point) module
//! - Type-safe builders for registering aggregate functions ([`aggregate`])
//! - Safe vector reading and writing helpers ([`vector`])
//! - A generic [`FfiState<T>`][aggregate::state::FfiState] that eliminates raw pointer management
//! - Documentation of every known `DuckDB` Rust FFI pitfall, with API designs that
//!   prevent most of them
//!
//! ## Quick Start
//!
//! ```rust,no_run
//! // In your extension's src/lib.rs:
//! use quack_rs::entry_point;
//! use quack_rs::error::ExtensionError;
//!
//! fn register(_con: libduckdb_sys::duckdb_connection) -> Result<(), ExtensionError> {
//!     // register_my_function(con)?;
//!     Ok(())
//! }
//!
//! // Generates the `#[unsafe(no_mangle)] extern "C"` entry point. Pass the full symbol
//! // name DuckDB looks up: `{extension_name}_init_c_api`.
//! entry_point!(my_extension_init_c_api, |con| register(con));
//! ```
//!
//! To write the entry point by hand instead, call
//! [`init_extension`][entry_point::init_extension] directly; the
//! [`entry_point`](mod@entry_point) module documentation shows how.
//!
//! ### Entry-point naming: C API v1 vs C API v2
//!
//! Two pairs of entry-point items carry `v2` for different reasons — do not
//! confuse them:
//!
//! | Item | `DuckDB` ABI | Exported symbol |
//! |------|--------------|-----------------|
//! | [`entry_point!`] / [`entry_point::init_extension`] | C API **v1** (`C_STRUCT`, raw `duckdb_connection`) | `<name>_init_c_api` |
//! | [`entry_point_v2!`] / [`entry_point::init_extension_v2`] | C API **v1** (`C_STRUCT`, ergonomic `&Connection` facade — quack-rs's 2nd-gen v1 macro) | `<name>_init_c_api` |
//! | `v2_entry_point!` / `v2::init_extension_v2` (`capi-v2-unstable`) | `DuckDB` 2.0 C API **v2** (`C_STRUCT_UNSTABLE`, `ExtensionHandle` + `ContextHandle`) | `<name>_init_c_api_v2` |
//!
//! ## Architecture
//!
//! The SDK is organized into focused modules:
//!
//! | Module | Purpose |
//! |--------|---------|
//! | [`abi`] | `DuckDB` C extension API layout verification (stable vs unstable region) |
//! | [`callback`] | Panic-safe `extern "C"` callback wrapper macros for every callback kind |
//! | [`chunk_writer`] | Auto-sizing chunk writer for table scan callbacks (auto `set_size` on drop) |
//! | [`data_chunk`] | Ergonomic wrapper for `DuckDB` data chunks |
//! | [`entry_point`](mod@entry_point) | Helper for the correct `{name}_init_c_api` C entry point |
//! | [`connection`] | `Connection` facade + `Registrar` trait for version-agnostic registration |
//! | [`aggregate`] | Builders for aggregate function registration |
//! | [`scalar`] | Builder for scalar function registration |
//! | [`cast`] | Builder for custom type cast functions |
//! | [`table`] | Builders for table function registration (raw `TableFunctionBuilder` + closure-based `TypedTableFunctionBuilder<S>`) |
//! | [`replacement_scan`] | `SELECT * FROM 'file.xyz'` replacement scan registration |
//! | [`sql_ident`] | SQL function and macro parameter name validation + keyword tables |
//! | [`sql_macro`] | SQL macro registration (`CREATE MACRO`) — no FFI callbacks |
//! | [`vector`] | Safe helpers for reading/writing `DuckDB` data vectors |
//! | [`vector::complex`] | STRUCT / LIST / MAP / ARRAY vector access (child vectors, offsets) |
//! | [`vector::struct_reader`] | Batched [`StructReader`][vector::StructReader] for STRUCT input vectors |
//! | `vector::ops` | Whole-vector operations driven by a selection vector (`duckdb-1-5` feature) |
//! | [`vector::struct_writer`] | Batched [`StructWriter`][vector::StructWriter] for STRUCT output vectors |
//! | [`types`] | `DuckDB` type system wrappers (`TypeId`, `LogicalType`) |
//! | [`datetime`] | `DATE`/`TIME`/`TIMESTAMP` calendar conversions, `HUGEINT`/`DECIMAL` helpers |
//! | [`interval`] | `INTERVAL` → microseconds conversion with overflow checking |
//! | [`error`] | `ExtensionError` for FFI error propagation |
//! | [`config`] | RAII wrapper for `DuckDB` database configuration |
//! | [`database`] | RAII `OwnedDatabase` handle (`duckdb_open_ext` / `duckdb_close`) |
//! | [`profiling`] | Query profiling tree inspection (`ProfilingInfo`) |
//! | [`task_state`] | Cooperative background task execution (`TaskState`) |
//! | [`value`] | RAII wrapper for `DuckDB` values with typed extraction |
//! | [`tls`] | Type-erased TLS configuration provider for HTTP-capable extensions |
//! | [`warning`] | Structured security warning API (`ExtensionWarning`, `WarningCollector`) |
//! | [`secrets`] | Secrets manager bridge trait (`SecretsManager`, `SecretEntry`) |
//! | [`query`] | Running SQL from an extension (`QueryResult`, `PreparedStatement`, `OwnedConnection`, `PendingResult`) |
//! | [`prelude`] | Convenience re-exports of the most commonly used items |
//! | [`appender`] | Bulk row appender (`Appender`) |
//! | [`table_description`] | Table metadata (column names, `DEFAULT`s) |
//! | `arrow` | Arrow C Data Interface bridge, no `arrow` crate dependency (`duckdb-1-5-4` feature) |
//! | `catalog` | Catalog entry lookup (`duckdb-1-5` feature) |
//! | `client_context` | Client context access (`duckdb-1-5` feature) |
//! | `config_option` | Extension-defined configuration options (`duckdb-1-5` feature) |
//! | `copy_function` | Custom `COPY TO` handlers and `COPY … FROM` readers (`duckdb-1-5` feature) |
//! | `error_data` | Structured error type + UTF-8 validation (`duckdb-1-5` feature) |
//! | `expression` | Bound expression inspection / constant folding (`duckdb-1-5` feature) |
//! | `file_system` | `DuckDB` virtual file system access (`duckdb-1-5` feature) |
//! | `instance_cache` | Shared database instance cache (`duckdb-1-5` feature) |
//! | `log_storage` | Custom `DuckDB` log storage registration (`duckdb-1-5` feature) |
//! | `selection_vector` | Zero-copy row-index selection vectors (`duckdb-1-5` feature) |
//! | `v2` | Opt-in `DuckDB` 2.0 C Extension API v2 entry-point & handle scaffold (`capi-v2-unstable` feature) |
//!
//! ## Safety
//!
//! All `unsafe` code within this SDK is intended to be sound, and each block is
//! documented. It has been audited; [`AUDIT.md`](https://github.com/tomtom215/quack-rs/blob/main/AUDIT.md)
//! records the passes and the defects they found. Extension authors
//! must write `unsafe extern "C"` callback functions (required by `DuckDB`'s C API),
//! but the SDK's helpers minimize the surface area of unsafe code within those
//! callbacks.
//!
//! The documentation convention is:
//!
//! - Every `unsafe fn` states what the caller must guarantee under `# Safety`;
//!   a trait's `unsafe` methods state it once, on the trait.
//! - Every `unsafe` block **inside a safe function** carries a `// SAFETY:`
//!   comment, because there the crate — not the caller — is asserting the
//!   invariant.
//! - Every `unsafe` block **inside an `unsafe fn`** carries one too, even when
//!   it only forwards the function's own contract (`unsafe_op_in_unsafe_fn` is
//!   denied crate-wide, so the block is required syntax); the comment then says
//!   which clause of the contract it relies on.
//!
//! `clippy::undocumented_unsafe_blocks` is enabled for library code and CI runs
//! clippy with `-D warnings`, so an unannotated block fails the build. Test
//! code is exempt: its invariants are the test's own setup.
//!
//! ## Design Principles
//!
//! 1. **Thin wrapper**: every abstraction must pay for itself in reduced boilerplate
//!    or improved safety. When in doubt, prefer simplicity.
//! 2. **No panics across FFI**: the entry point macros, the `*_callback!` macros in
//!    [`callback`], the closure-based builders and [`FfiState`][aggregate::state::FfiState]'s
//!    callbacks run user code under `catch_unwind`, so a panic becomes a SQL error. A raw
//!    `unsafe extern "C" fn` that you pass to a builder yourself is installed as written,
//!    with no guard; define it with the matching `*_callback!` macro or wrap its body in
//!    [`catch_ffi_panic`][callback::catch_ffi_panic]. Library code panics only where a
//!    `# Panics` section says so.
//! 3. **Bounded version range**: `libduckdb-sys` uses `>=1.4.4, <1.20100`, and the crate
//!    supports `DuckDB` 1.4.4 through 2.0.x. `libduckdb-sys` numbers `DuckDB` 2.0.0 `1.20000.0`
//!    (published 2026-10-22) and `DuckDB` 2.1.0 will be `1.20100.0`, so the bound admits the 2.0
//!    bindings and stops before 2.1. The upper bound is deliberate: see `CONTRIBUTING.md`,
//!    "Releasing".
//!    CI tests against 1.4.4, 1.4.5, 1.5.0, 1.5.3, 1.5.4, 1.5.5, 1.5.6 and 2.0.0, and loads an
//!    extension into 1.4.4, 1.5.0, 1.5.5, 1.5.6, 2.0.0 and the latest `DuckDB` release.
//! 4. **Testable business logic**: state structs have zero FFI dependencies.
//!
//! ## Pitfalls
//!
//! See [`LESSONS.md`](https://github.com/tomtom215/quack-rs/blob/main/LESSONS.md)
//! for every known `DuckDB` Rust FFI pitfall, with symptoms, root causes, and fixes.
//!
//! One of them, Pitfall L1 (COMBINE must propagate config fields), produces
//! silently wrong results rather than an error:
//!
//! `DuckDB`'s segment tree creates fresh target states with `state_init` —
//! `T::default()` for an [`FfiState<T>`][aggregate::state::FfiState] — and then
//! calls `combine` to merge source states into them. So your `combine` callback
//! MUST copy ALL configuration fields from source to target, not just
//! accumulated data: a field left at its `Default` value will be wrong at
//! finalize time, producing silently incorrect results.
//!
//! See [`aggregate::callbacks::CombineFn`] for details.

#![deny(unsafe_op_in_unsafe_fn)]
#![warn(missing_docs)]
// docs.rs documents the crate on a nightly with the `docsrs` cfg set, where
// `doc_cfg` labels every `cfg`-gated item ("Available on crate feature
// `duckdb-1-5` only") from its `#[cfg]` alone (current nightlies removed
// `doc_auto_cfg` and do this under `doc_cfg`). A stable build never sets `docsrs`,
// so this line is inert there. Locally:
// `RUSTDOCFLAGS="--cfg docsrs" cargo +nightly doc --features duckdb-1-5-4`.
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(
    test,
    allow(
        clippy::undocumented_unsafe_blocks,
        reason = "unit tests construct raw FFI fixtures whose invariants are the test setup"
    )
)]

// quack-rs supports 64-bit targets and `wasm32-unknown-emscripten` (the
// DuckDB-WASM target). The `duckdb_string_t` layout reserves 8 bytes for the
// heap pointer regardless of pointer width — see `vector::string` for details.
#[cfg(not(any(target_pointer_width = "64", target_arch = "wasm32")))]
compile_error!("quack-rs supports 64-bit targets and wasm32-unknown-emscripten.");

pub mod abi;
pub mod aggregate;
pub mod callback;
pub mod cast;
pub mod chunk_writer;
pub mod config;
pub mod connection;
pub mod data_chunk;
pub mod database;
pub mod datetime;
mod debug_repr;
pub mod entry_point;
pub mod error;
mod extra_info;
pub mod interval;
pub mod prelude;
pub mod profiling;
pub mod query;
pub mod replacement_scan;
pub mod scalar;
pub mod secrets;
pub mod sql_ident;
pub mod sql_macro;
pub mod table;
pub mod task_state;
pub mod tls;
pub mod types;
pub mod value;
pub mod vector;
pub mod warning;

// Stable C API; a few methods need `duckdb-1-5`, the module does not.
pub mod appender;

// DuckDB 1.5.0+ modules — gated behind a `duckdb-1-5*` feature flag.
#[cfg(feature = "duckdb-1-5-4")]
pub mod arrow;
#[cfg(feature = "duckdb-1-5")]
pub mod catalog;
#[cfg(feature = "duckdb-1-5")]
pub mod client_context;
#[cfg(feature = "duckdb-1-5")]
pub mod config_option;
#[cfg(feature = "duckdb-1-5")]
pub mod copy_function;
#[cfg(feature = "duckdb-1-5")]
pub mod error_data;
#[cfg(feature = "duckdb-1-5")]
pub mod expression;
#[cfg(feature = "duckdb-1-5")]
pub mod file_system;
#[cfg(feature = "duckdb-1-5")]
pub mod instance_cache;
#[cfg(feature = "duckdb-1-5")]
pub mod log_storage;
#[cfg(feature = "duckdb-1-5")]
pub mod selection_vector;
pub mod table_description;

// Opt-in DuckDB 2.0 C Extension API v2 entry-point & core scaffold.
#[cfg(feature = "capi-v2-unstable")]
pub mod v2;

/// The `DuckDB` C API version string required by [`duckdb_rs_extension_api_init`][libduckdb_sys::duckdb_rs_extension_api_init].
///
/// Every `DuckDB` release from v1.4.x through v1.5.5 declares C extension API
/// version `v1.2.0` (`DUCKDB_EXTENSION_API_VERSION_{MAJOR,MINOR,PATCH}` in
/// v1.5.5's `duckdb_extension.h` are 1, 2, 0). v1.5.6 declares `v1.5.6` and,
/// like every release, loads any C API version up to its own, so `v1.2.0`
/// works across the whole supported range. If you are targeting a different
/// `DuckDB` release, read that value from its `duckdb_extension.h`.
///
/// # Pitfall P2: C API version ≠ `DuckDB` release version
///
/// The `-dv` flag passed to `append_extension_metadata.py` must be this value
/// (`"v1.2.0"`), **not** the `DuckDB` release version (`"v1.4.4"` / `"v1.5.0"` /
/// `"v1.5.3"`). With the wrong value the metadata script still succeeds, and
/// `LOAD` then refuses the file: "The file was built for `DuckDB` C API version
/// 'v1.5.5', but we can only load extensions built for `DuckDB` C API 'v1.2.0'
/// and lower".
///
/// See [Pitfall P2](https://quack-rs.com/reference/pitfalls.html#p2-metadata-version-is-c-api-version-not-duckdb-version) for full details.
pub const DUCKDB_API_VERSION: &str = "v1.2.0";

/// The C extension API version to stamp an extension that uses the
/// `duckdb-1-5` features with: `--abi-type C_STRUCT --duckdb-version v1.5.6`.
///
/// `DuckDB` v1.5.6 declared every slot of `duckdb_ext_api_v1` stable for an
/// extension targeting C API v1.5.6, and v2.0.0 still declares v1.5.6 as its
/// V1 C API version, only appending to that layout. So a binary stamped with
/// this version is refused by `DuckDB` v1.2.0 – v1.5.5 (whose C API is
/// [`DUCKDB_API_VERSION`]) and loads into v1.5.6 and v2.0.0.
///
/// It replaces `C_STRUCT_UNSTABLE` for V1 extensions: `DuckDB` 2.0 routes a
/// `C_STRUCT_UNSTABLE` binary to the C API v2 entry point
/// (`<name>_init_c_api_v2`), which is provided behind the opt-in
/// `capi-v2-unstable` feature (`quack_rs::v2`).
pub const DUCKDB_API_VERSION_1_5_6: &str = "v1.5.6";
