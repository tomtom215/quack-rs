// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Whole-vector operations (`DuckDB` 1.5.0+).
//!
//! [`SelectionVector`] is `DuckDB`'s
//! zero-copy filtering primitive — and on its own it does nothing. These are the
//! operations that consume one, plus the standalone [`OwnedVector`] that gives a
//! copy somewhere to land.
//!
//! # The one thing to know before slicing
//!
//! [`slice()`] turns its vector into a **dictionary vector**: the payload stays
//! put and the vector gains an indirection through the selection. That is the
//! point — no data is copied — but it also means
//! raw access is unsafe even before the first read. On a dictionary vector
//! `duckdb_vector_get_data` returned a pointer on 1.5.6 but threw a C++
//! exception on 2.0.1 (see `scripts/probe-vector-slice.cpp`). Do not construct
//! a reader or writer until the rows have been materialized in a flat vector.
//!
//! quack-rs's readers are flat readers, which is correct everywhere `DuckDB`
//! hands an extension a vector — `CAPIScalarFunction`, `CAPIAggregateUpdate`,
//! the cast bridge and the copy sink all call `Flatten()` on their inputs first
//! (verified in `DuckDB` 1.5.4's `src/main/capi/*.cpp`), and
//! `duckdb_fetch_chunk` flattens query results. Three operations can make a
//! vector non-flat, and after each the guarantee has to be re-established by
//! hand: [`slice()`] (a dictionary vector), [`reference_value()`] (a constant
//! vector) and [`reference_vector()`] from a non-flat source (the target takes
//! the source's layout). `arrow::data_chunk_from_arrow` also receives non-flat
//! vectors from `DuckDB` — dictionary vectors for dictionary-encoded columns,
//! constant vectors for null-typed ones — and flattens them itself before
//! returning.
//!
//! Prefer [`copy_selected()`]: it writes the selected rows into a flat
//! destination, which every reader in this crate can then read normally.
//!
//! # Example: copy selected rows to a flat vector
//!
//! ```rust,no_run
//! use quack_rs::selection_vector::SelectionVector;
//! use quack_rs::vector::ops::{copy_selected, OwnedVector};
//! use quack_rs::types::{LogicalType, TypeId};
//!
//! # fn demo(src: libduckdb_sys::duckdb_vector, row_count: usize)
//! # -> Result<(), quack_rs::error::ExtensionError> {
//! // Keep every third row.
//! let kept: Vec<u32> = (0..row_count as u32).step_by(3).collect();
//! let mut sel = SelectionVector::new(kept.len())?;
//! sel.as_mut_slice().copy_from_slice(&kept);
//!
//! let dst = OwnedVector::new(&LogicalType::new(TypeId::BigInt), kept.len())?;
//! // SAFETY: `src` holds BIGINT, every index in `sel` is a valid `src` row,
//! // and `dst` has room for `kept.len()` of them.
//! unsafe { copy_selected(src, dst.as_raw(), &sel, kept.len(), 0, 0) };
//! # Ok(())
//! # }
//! ```

use libduckdb_sys::{duckdb_logical_type, duckdb_vector, idx_t};

use crate::error::ExtensionError;
use crate::selection_vector::SelectionVector;
use crate::types::LogicalType;
use crate::value::Value;

/// The most elements [`OwnedVector::new`] will ask `DuckDB` to put in one vector.
///
/// This is `DConstants::MAX_VECTOR_SIZE` (2^37), the same ceiling `DuckDB`
/// enforces when a list child vector grows (`VectorListBuffer::Reserve`).
///
/// It applies to the vector itself and to every child vector it creates. An
/// `ARRAY(T, n)` child holds `capacity * n` elements, so an array type lowers
/// the usable row capacity accordingly. Every physical element is at most 16
/// bytes, so a vector within this bound needs at most 2 TiB and its size can
/// never wrap a 64-bit multiply.
///
/// On a 32-bit target (wasm32) the allocation is the tighter bound: `DuckDB`
/// narrows a buffer's 64-bit size to `size_t` when it allocates, so a vector
/// of 2^32 bytes or more would get a wrapped, undersized buffer. There the
/// bound is the most 16-byte elements whose bytes fit a `usize`, 2^28 - 1.
#[allow(
    clippy::cast_possible_truncation,
    reason = "at most usize::MAX / 16 or 2^37, whichever is smaller, so it fits"
)]
pub const MAX_CAPACITY: usize =
    max_capacity_within(crate::vector::list_builder::MAX_ALLOCATION_BYTES) as usize;

/// [`MAX_CAPACITY`] for an allocation limit of `allocation_bytes`: 2^37, or
/// the most 16-byte elements (the widest physical type) that fit it.
const fn max_capacity_within(allocation_bytes: u64) -> u64 {
    let fitting = allocation_bytes / 16;
    if fitting < crate::vector::list_builder::MAX_LIST_CHILD_CAPACITY {
        fitting
    } else {
        crate::vector::list_builder::MAX_LIST_CHILD_CAPACITY
    }
}

/// The largest number of elements any single vector — `ty` itself or a child
/// vector `DuckDB` allocates for it — would hold for a `rows`-row vector of
/// `ty`, or `None` if that number does not fit in a `u64` (or `DuckDB`
/// returned no child type, which it does not for a well-formed type).
///
/// Mirrors `Vector::Initialize` and its buffers in `DuckDB`'s
/// `src/common/types/vector.cpp` / `vector_buffer.cpp`: `STRUCT` and `UNION`
/// children, the `LIST` child and both `MAP` children are created with the
/// parent's capacity; an `ARRAY(T, n)` child with `capacity * n`.
///
/// # Safety
///
/// `ty` must be a valid logical type handle.
unsafe fn max_elements_per_vector(ty: duckdb_logical_type, rows: u64) -> Option<u64> {
    // SAFETY: forwarded from this function's contract.
    unsafe { max_elements_per_vector_at(ty, rows, 0) }
}

/// Depth-bounded worker for [`max_elements_per_vector`] (`MED-09`).
///
/// # Safety
///
/// `ty` must be a valid logical type handle.
unsafe fn max_elements_per_vector_at(
    ty: duckdb_logical_type,
    rows: u64,
    depth: usize,
) -> Option<u64> {
    use libduckdb_sys::{
        DUCKDB_TYPE_DUCKDB_TYPE_ARRAY as ARRAY, DUCKDB_TYPE_DUCKDB_TYPE_LIST as LIST,
        DUCKDB_TYPE_DUCKDB_TYPE_MAP as MAP, DUCKDB_TYPE_DUCKDB_TYPE_STRUCT as STRUCT,
        DUCKDB_TYPE_DUCKDB_TYPE_UNION as UNION,
    };
    if depth > crate::table::type_check::MAX_TYPE_NESTING {
        return None;
    }
    // SAFETY: `ty` is valid per this function's contract. Each child handle
    // returned below is owned, and `LogicalType::from_raw` destroys it.
    unsafe {
        let child = |raw: duckdb_logical_type, child_rows: u64| {
            if raw.is_null() {
                return None;
            }
            let owned = LogicalType::from_raw(raw);
            max_elements_per_vector_at(owned.as_raw(), child_rows, depth + 1)
        };
        let mut most = rows;
        match libduckdb_sys::duckdb_get_type_id(ty) {
            ARRAY => {
                let size = libduckdb_sys::duckdb_array_type_array_size(ty);
                let child_rows = rows.checked_mul(size)?;
                most = most.max(child(
                    libduckdb_sys::duckdb_array_type_child_type(ty),
                    child_rows,
                )?);
            }
            LIST => {
                most = most.max(child(libduckdb_sys::duckdb_list_type_child_type(ty), rows)?);
            }
            MAP => {
                most = most.max(child(libduckdb_sys::duckdb_map_type_key_type(ty), rows)?);
                most = most.max(child(libduckdb_sys::duckdb_map_type_value_type(ty), rows)?);
            }
            STRUCT => {
                for i in 0..libduckdb_sys::duckdb_struct_type_child_count(ty) {
                    most = most.max(child(
                        libduckdb_sys::duckdb_struct_type_child_type(ty, i),
                        rows,
                    )?);
                }
            }
            UNION => {
                for i in 0..libduckdb_sys::duckdb_union_type_member_count(ty) {
                    most = most.max(child(
                        libduckdb_sys::duckdb_union_type_member_type(ty, i),
                        rows,
                    )?);
                }
            }
            _ => {}
        }
        Some(most)
    }
}

/// A flat `duckdb_vector` this crate allocated, destroyed on drop.
///
/// `DuckDB` normally hands an extension the vectors it should read or write.
/// This is for the cases where an extension needs one of its own: a
/// destination for [`copy_selected`], a staging buffer, or a vector to hand to
/// [`Appender::append_chunk`][crate::appender::Appender::append_chunk].
///
/// Requires `duckdb-1-5`: `duckdb_create_vector` sits in the unstable region of
/// the C API struct.
#[derive(Debug)]
pub struct OwnedVector {
    vector: duckdb_vector,
}

impl OwnedVector {
    /// Allocates a flat vector of `logical_type` with room for `capacity` rows.
    ///
    /// # Errors
    ///
    /// Returns an error, before anything is allocated, if `capacity` — or
    /// `capacity` times the sizes of the `ARRAY` types nested in
    /// `logical_type` — exceeds [`MAX_CAPACITY`]. Also returns an error if
    /// `DuckDB` refuses to allocate the vector: an `INVALID` or `ANY` type, or
    /// an allocation that fails.
    ///
    /// The capacity check is not optional hygiene. `DuckDB` sizes the buffer
    /// as `capacity * element_size` with an unchecked multiply
    /// (`VectorBuffer::CreateStandardVector`, `vector_buffer.cpp`), and an
    /// `ARRAY` child as `capacity * array_size`, also unchecked. A capacity
    /// that wraps gets a small buffer and a success return, and writes inside
    /// the capacity this function reported would then overflow the heap.
    pub fn new(logical_type: &LogicalType, capacity: usize) -> Result<Self, ExtensionError> {
        let rows = u64::try_from(capacity).unwrap_or(u64::MAX);
        // SAFETY: `logical_type` is a live handle for the duration of the call.
        let elements = unsafe { max_elements_per_vector(logical_type.as_raw(), rows) };
        match elements {
            Some(n) if n <= MAX_CAPACITY as u64 => {}
            _ => {
                return Err(ExtensionError::new(format!(
                    "OwnedVector capacity {capacity} is out of range: the vector (or an \
                     ARRAY child, which holds capacity * array_size elements) would exceed \
                     DuckDB's maximum of {MAX_CAPACITY} elements per vector"
                )));
            }
        }
        // SAFETY: `logical_type` is a live handle for the duration of the call;
        // DuckDB returns an owned vector or null. `rows` fits in `idx_t` because
        // it is at most `MAX_CAPACITY`.
        let vector = unsafe { libduckdb_sys::duckdb_create_vector(logical_type.as_raw(), rows) };
        if vector.is_null() {
            return Err(ExtensionError::new(
                "duckdb_create_vector returned null: the logical type cannot back a vector \
                 (ANY and INVALID cannot), or the capacity is out of range",
            ));
        }
        Ok(Self { vector })
    }

    /// Returns the raw handle. Do not destroy it — this value still owns it.
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_vector {
        self.vector
    }

    /// Relinquishes ownership, returning the raw handle.
    ///
    /// The caller becomes responsible for `duckdb_destroy_vector`.
    #[must_use]
    pub const fn into_raw(self) -> duckdb_vector {
        let raw = self.vector;
        std::mem::forget(self);
        raw
    }
}

impl Drop for OwnedVector {
    // The only effect is a `duckdb_destroy_vector`, which needs a live engine to
    // reach and a leak checker to observe. That is what CI's LeakSanitizer job
    // over the end-to-end suite is for; a `--lib` run cannot see it.
    #[cfg_attr(test, mutants::skip)]
    fn drop(&mut self) {
        // SAFETY: `self.vector` was allocated by `duckdb_create_vector` and is
        // destroyed exactly once.
        unsafe { libduckdb_sys::duckdb_destroy_vector(&raw mut self.vector) };
    }
}

/// Copies the rows `sel` names from `src` into `dst`.
///
/// The destination stays **flat**, so the ordinary
/// [`VectorReader`][crate::vector::VectorReader] reads it correctly — which is
/// why this is the filtering primitive to reach for first, ahead of [`slice()`].
///
/// `duckdb.h` on the offsets: `src_count` is "the number of entries from
/// selection vector to copy … the effective length of the selection vector
/// starting from index 0", `src_offset` is "the offset in the selection vector
/// to copy from (important: actual number of items copied = `src_count` -
/// `src_offset`)", and `dst_offset` is where in `dst` to start writing. So to copy
/// all of `sel`, pass `src_count = sel.len()` and `src_offset = 0`.
///
/// # Safety
///
/// - `src` and `dst` must be valid vectors of the **same** logical type.
/// - Every index in `sel[src_offset..src_count]` must be a valid row of `src`.
/// - `dst` must have room for `dst_offset + (src_count - src_offset)` rows.
/// - `src_offset <= src_count <= sel.len()`.
pub unsafe fn copy_selected(
    src: duckdb_vector,
    dst: duckdb_vector,
    sel: &SelectionVector,
    src_count: usize,
    src_offset: usize,
    dst_offset: usize,
) {
    // SAFETY: forwarded from this function's own contract.
    unsafe {
        libduckdb_sys::duckdb_vector_copy_sel(
            src,
            dst,
            sel.as_raw(),
            idx_t::try_from(src_count).unwrap_or(idx_t::MAX),
            idx_t::try_from(src_offset).unwrap_or(idx_t::MAX),
            idx_t::try_from(dst_offset).unwrap_or(idx_t::MAX),
        );
    }
}

/// Reorders or filters `vector` in place through `sel`, without copying its
/// payload.
///
/// # This makes the vector non-flat
///
/// `duckdb.h`: "Turns the vector into a dictionary vector." Row `i` of the
/// result is element `sel[i]` of the original payload. Even constructing a
/// [`VectorReader`][crate::vector::VectorReader] or writer over this dictionary
/// can abort the process if the data accessor throws through the C API.
///
/// Use it when the vector's next stop is `DuckDB` itself, which understands
/// dictionary vectors. When *you* need to read the result, use
/// [`copy_selected`] into a flat destination instead.
///
/// # Safety
///
/// - `vector` must be a valid vector this extension owns or was handed to write.
/// - `len` must not exceed the vector's length, and every index in `sel[..len]`
///   must be a valid row of `vector`.
/// - No [`VectorReader`][crate::vector::VectorReader] or
///   [`VectorWriter`][crate::vector::VectorWriter] over `vector` may be used
///   afterwards: both cache the pre-slice data pointer and both assume flat
///   indexing.
/// - `sel` must not be modified while `vector` is in use. `DuckDB` copies a
///   `SelectionVector` by sharing its buffer (`selection_vector.hpp`), so the
///   sliced vector reads through `sel`'s indices, not a copy of them: a later
///   write through [`SelectionVector::as_mut_slice`] silently changes which
///   rows `vector` holds. Dropping `sel` is fine — the shared buffer is
///   reference-counted.
///
/// [`SelectionVector::as_mut_slice`]: crate::selection_vector::SelectionVector::as_mut_slice
pub unsafe fn slice(vector: duckdb_vector, sel: &SelectionVector, len: usize) {
    // SAFETY: forwarded from this function's own contract.
    unsafe {
        libduckdb_sys::duckdb_slice_vector(
            vector,
            sel.as_raw(),
            idx_t::try_from(len).unwrap_or(idx_t::MAX),
        );
    }
}

/// Fills `vector` with a single constant value.
///
/// `duckdb.h`: "Copies the value from `value` to `vector`." This is how an
/// extension emits "the same answer for every row" without writing it row by
/// row, and it is what `DuckDB` does internally for a constant expression.
///
/// # Safety
///
/// - `vector` must be a valid, writable vector.
/// - `value`'s logical type must equal the vector's exactly. `DuckDB` does not
///   reinterpret a mismatched value: it sizes the buffers from the value's
///   type, casts the value (aborting the process when the cast throws, as for
///   `'abc'` into `BIGINT`), and writes data of the vector's type into those
///   buffers, so a narrower value type can overflow them and a `NULL` of the
///   wrong type (such as [`Value::null_value`]) leaves a `LIST` vector without
///   its child buffer. To fill a vector with `NULL`, use a typed `NULL` of the
///   vector's own type.
/// - As with [`slice()`], the result is not a flat vector: do not read it back
///   through a [`VectorReader`][crate::vector::VectorReader].
pub unsafe fn reference_value(vector: duckdb_vector, value: &Value) {
    // SAFETY: forwarded from this function's own contract; `value` outlives the
    // call and DuckDB copies from it.
    unsafe { libduckdb_sys::duckdb_vector_reference_value(vector, value.as_raw()) };
}

/// Makes `to` reference `from`'s data instead of its own.
///
/// `duckdb.h`: "Changes `to_vector` to reference `from_vector`. After, the
/// vectors share ownership of the data." No payload is copied. That ownership
/// does not always reach the bytes: a column other than the first of a chunk
/// from `arrow::data_chunk_from_arrow` (`duckdb-1-5-4`) points
/// into Arrow buffers that only column 0 keeps alive.
///
/// # Safety
///
/// - Both vectors must be valid and of the same logical type.
/// - `from` must outlive every read of `to`.
/// - Any [`VectorReader`][crate::vector::VectorReader] or
///   [`VectorWriter`][crate::vector::VectorWriter] built over `to` before this
///   call caches the old data pointer and must not be used afterwards.
pub unsafe fn reference_vector(to: duckdb_vector, from: duckdb_vector) {
    // SAFETY: forwarded from this function's own contract.
    unsafe { libduckdb_sys::duckdb_vector_reference_vector(to, from) };
}

#[cfg(test)]
mod tests {
    /// `OwnedVector::new` refuses anything above `DuckDB`'s
    /// `DConstants::MAX_VECTOR_SIZE` (2^37 elements) — and nothing below it —
    /// on a 64-bit target. On a 32-bit one the allocation binds first: 2^28 - 1
    /// elements of 16 bytes fit a `u32`, 2^28 do not.
    #[test]
    fn max_capacity_is_duckdbs_max_vector_size_or_what_one_allocation_holds() {
        #[cfg(target_pointer_width = "64")]
        assert_eq!(super::MAX_CAPACITY, 137_438_953_472);
        assert_eq!(super::max_capacity_within(u64::MAX), 1 << 37);
        let wasm32 = u64::from(u32::MAX);
        assert_eq!(super::max_capacity_within(wasm32), (1 << 28) - 1);
        assert!(super::max_capacity_within(wasm32) * 16 <= wasm32);
        assert!(usize::try_from(super::MAX_CAPACITY as u64 * 16).is_ok());
    }
}
