// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Safe helpers for reading from and writing to `DuckDB` data vectors.
//!
//! `DuckDB` represents columnar data as "vectors" — arrays of typed values
//! with an associated validity bitmap for NULL tracking. This module provides
//! safe wrappers that eliminate the raw pointer arithmetic and undocumented
//! struct layouts that trip up extension authors.
//!
//! # Pitfalls solved by this module
//!
//! - **L4**: `ensure_validity_writable` — [`VectorWriter`] calls this automatically
//!   before any NULL-setting operation.
//! - **L5**: Boolean reading — [`VectorReader`] always reads bytes as `u8 != 0`,
//!   never as `bool`, preventing undefined behaviour.
//! - **P7**: `duckdb_string_t` format — [`string`] handles both the inline (≤12 bytes)
//!   and pointer (>12 bytes) cases.
//! - **Stale child pointers** — [`ListBuilder`] re-fetches the child writer after
//!   every `reserve`, which reallocates the child vector. See
//!   [`list_builder`][mod@list_builder].

pub mod complex;
pub mod decimal;
pub mod list_builder;
mod nested_null;
#[cfg(feature = "duckdb-1-5")]
pub mod ops;
pub mod reader;
pub mod string;
pub mod struct_reader;
pub mod struct_writer;
pub mod traits;
pub mod uuid;
pub mod validity;
pub mod writer;

pub use decimal::{DecimalReader, DecimalWriter};
pub use list_builder::{max_child_capacity, ListBuilder, MAX_LIST_CHILD_CAPACITY};
#[cfg(feature = "duckdb-1-5")]
pub use ops::OwnedVector;
pub use reader::VectorReader;
pub use string::{read_duck_blob, read_duck_string, DuckStringView};
pub use struct_reader::StructReader;
pub use struct_writer::StructWriter;
pub use traits::{VectorRead, VectorWrite};
pub use uuid::{uuid_from_storage, uuid_to_storage};
pub use validity::ValidityBitmap;
pub use writer::VectorWriter;

/// Returns the default vector size used by `DuckDB` (typically 2048).
#[cfg_attr(test, mutants::skip)]
pub fn vector_size() -> u64 {
    // SAFETY: this call takes no arguments and reads a compile-time constant.
    unsafe { libduckdb_sys::duckdb_vector_size() as u64 }
}

/// Returns the logical type of a vector.
///
/// # Safety
/// `vector` must be a valid `duckdb_vector`.
pub unsafe fn vector_get_column_type(
    vector: libduckdb_sys::duckdb_vector,
) -> crate::types::LogicalType {
    // SAFETY: `duckdb_vector_get_column_type` returns null for a null handle and
    // otherwise reads `v->GetType()` (data_chunk-c.cpp); the `# Safety` contract
    // makes `vector` a valid `duckdb_vector`.
    let raw = unsafe { libduckdb_sys::duckdb_vector_get_column_type(vector) };
    // SAFETY: `from_raw` needs a non-null handle that it alone will destroy. For
    // a valid vector `raw` is `new LogicalType(v->GetType())`
    // (data_chunk-c.cpp), a fresh allocation that duckdb.h says must be
    // destroyed with `duckdb_destroy_logical_type`, which `LogicalType`'s `Drop`
    // does; `raw` is not used again (and `from_raw` asserts it is non-null).
    unsafe { crate::types::LogicalType::from_raw(raw) }
}
