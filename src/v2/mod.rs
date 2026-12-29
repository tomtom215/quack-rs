// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Opt-in `DuckDB` 2.0 C Extension API **v2** entry-point and core scaffold
//! (feature `capi-v2-unstable`).
//!
//! # Unstable ABI Warning (`C_STRUCT_UNSTABLE`)
//!
//! `DuckDB` 2.0.1 LTS marks the entire C API v2 surface (`duckdb_v2.h` /
//! `duckdb_extension_v2.h`) as **unstable**: no v2 function has been stabilized
//! yet, and loadable extensions targeting v2 MUST be stamped with
//! `--abi-type C_STRUCT_UNSTABLE --duckdb-version v2.0.1` (pinned to the exact
//! `DuckDB` release they were compiled against).
//!
//! The loader checks the release stamp and supplies the table via `get_api`.
//! The requested API string is not a release check. The SDK performs no
//! independent release comparison. Static linking supplies no table and
//! [`crate::static_extension_descriptor!`] refuses it at registration.
//!
//! This module is completely opt-in behind `capi-v2-unstable`, additive with
//! `--all-features`, and adds zero overhead when disabled. Extensions seeking
//! cross-release portability across `DuckDB` 1.5.6 and 2.0.x should continue
//! using the C API v1 entry point ([`mod@crate::entry_point`]).
//!
//! > **Naming note**: [`crate::v2_entry_point!`] and [`init_extension_v2`] in
//! > this module target `DuckDB`'s **C API v2** (`<name>_init_c_api_v2`). By
//! > contrast, [`crate::entry_point_v2!`] and
//! > [`crate::entry_point::init_extension_v2`] target **C API v1**
//! > (`<name>_init_c_api`) using `quack-rs`'s second-generation `&Connection`
//! > facade.
//!
//! # Provided Building Blocks
//!
//! - [`entry_point`]: `DUCKDB_V2_API_VERSION` (`"v2.0.0"`),
//!   [`init_extension_v2`], and [`crate::v2_entry_point!`] exporting
//!   `<name>_init_c_api_v2`.
//! - [`error`]: [`V2Error`], RAII [`ErrorInfo`], [`check_v2`], and
//!   [`write_load_error`].
//! - [`mod@str`]: safe conversions between Rust `&str` / `String` and
//!   `duckdb_v2_str`.
//! - [`handles`]: lifetime-bound [`ExtensionHandle`], [`ContextHandle`],
//!   [`FactoryHandle`], and [`library_version`].
//! - [`static_ext`]: `#[repr(C)]` [`DuckDbExtensionDescriptor`]
//!   (`DUCKDB_EXTENSION_DESCRIPTOR_VERSION = 2`) and
//!   [`crate::static_extension_descriptor!`] matching
//!   `duckdb_static_extension.h`.

pub mod entry_point;
pub mod error;
pub mod ffi;
pub mod handles;
pub mod static_ext;
pub mod str;

#[doc(hidden)]
pub use entry_point::__v2_entry_point;
pub use entry_point::{init_extension_v2, RawExtensionInput, DUCKDB_V2_API_VERSION};
pub use error::{check_v2, write_load_error, ErrorInfo, V2Error};
pub use ffi::DUCKDB_V2_ERROR;
pub use handles::{library_version, ContextHandle, ExtensionHandle, FactoryHandle};
pub use static_ext::{DuckDbExtensionDescriptor, DUCKDB_EXTENSION_DESCRIPTOR_VERSION};
pub use str::{v2_str_as_bytes, v2_str_from_rust, v2_str_to_string};
