// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Ergonomic wrapper around `DuckDB` data chunks.
//!
//! [`DataChunk`] provides safe, convenient access to the vectors and metadata
//! of a `duckdb_data_chunk`, eliminating the raw FFI calls that extension
//! authors currently need to write in every scan callback.
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::data_chunk::DataChunk;
//! use quack_rs::vector::{VectorWriter, VectorReader};
//! use libduckdb_sys::{duckdb_function_info, duckdb_data_chunk};
//!
//! unsafe extern "C" fn my_scan(info: duckdb_function_info, output: duckdb_data_chunk) {
//!     let chunk = unsafe { DataChunk::from_raw(output) };
//!     let mut writer = unsafe { chunk.writer(0) };
//!     unsafe { writer.write_i64(0, 42) };
//!     unsafe { chunk.set_size(1) };
//! }
//! ```

use libduckdb_sys::{
    duckdb_data_chunk, duckdb_data_chunk_get_column_count, duckdb_data_chunk_get_size,
    duckdb_data_chunk_get_vector, duckdb_data_chunk_set_size, duckdb_vector, idx_t,
};

use crate::chunk_writer::ChunkWriter;
use crate::vector::complex::StructVector;
use crate::vector::{StructReader, StructWriter, VectorReader, VectorWriter};

/// A non-owning wrapper around a `duckdb_data_chunk`.
///
/// This wrapper does **not** destroy the chunk on drop — `DuckDB` owns the
/// chunk and manages its lifetime. `DataChunk` simply provides ergonomic
/// methods for accessing vectors and metadata within callback functions.
#[derive(Debug)]
pub struct DataChunk {
    raw: duckdb_data_chunk,
}

impl DataChunk {
    /// Wraps a raw `duckdb_data_chunk` handle.
    ///
    /// # Safety
    ///
    /// `raw` must be a valid `duckdb_data_chunk` obtained from a `DuckDB`
    /// callback (e.g., a scan callback's `output` parameter or an aggregate
    /// `update` callback's `input` chunk). The chunk must remain valid for
    /// the lifetime of this wrapper.
    #[inline]
    #[must_use]
    pub const unsafe fn from_raw(raw: duckdb_data_chunk) -> Self {
        Self { raw }
    }

    /// Returns the number of rows in this data chunk.
    #[inline]
    #[must_use]
    // Nothing but `duckdb_data_chunk_get_size`, and a chunk cannot be built
    // without a live engine, so the `--lib` mutation run cannot observe this
    // returning anything. The end-to-end suite reads it on every scan.
    #[cfg_attr(test, mutants::skip)]
    pub fn size(&self) -> usize {
        // SAFETY: self.raw is valid per constructor contract.
        usize::try_from(unsafe { duckdb_data_chunk_get_size(self.raw) }).unwrap_or(0)
    }

    /// Sets the number of rows in this data chunk.
    ///
    /// Call this in scan callbacks after writing output rows. Set to `0` to
    /// signal end of stream.
    ///
    /// # Safety
    ///
    /// `size` must not exceed the chunk's capacity (typically 2048).
    #[inline]
    pub unsafe fn set_size(&self, size: usize) {
        // SAFETY: self.raw is valid per constructor contract.
        unsafe { duckdb_data_chunk_set_size(self.raw, size as idx_t) };
    }

    /// Returns the number of columns in this data chunk.
    #[inline]
    #[must_use]
    // As `size`: a bare `duckdb_data_chunk_get_column_count`.
    #[cfg_attr(test, mutants::skip)]
    pub fn column_count(&self) -> usize {
        // SAFETY: self.raw is valid per constructor contract.
        usize::try_from(unsafe { duckdb_data_chunk_get_column_count(self.raw) }).unwrap_or(0)
    }

    /// Returns `true` when **any** column of this chunk is NULL at `row`.
    ///
    /// This is the SQL-standard NULL-propagation predicate for a scalar
    /// function: if any argument is NULL, the result is NULL.
    ///
    /// # Why you have to ask
    ///
    /// [`NullHandling::DefaultNullHandling`][crate::types::NullHandling::DefaultNullHandling]
    /// does **not** make `DuckDB` propagate NULLs for a C API scalar function at
    /// run time — see
    /// [`propagate_nulls`][Self::propagate_nulls] for the details and the
    /// evidence.
    ///
    /// For a hot loop over many columns, prefer
    /// [`propagate_nulls`][Self::propagate_nulls], which resolves each column's
    /// validity pointer once instead of once per row.
    ///
    /// # Safety
    ///
    /// - `row` must be less than [`size`][Self::size].
    /// - The chunk must be a valid input chunk for the current callback, and
    ///   every column vector must be a **flat** vector covering at least
    ///   [`size`][Self::size] rows. (Callbacks receive flattened chunks, but an
    ///   [`OwnedDataChunk`](crate::query::OwnedDataChunk) populated with
    ///   `reference_value` (`CONSTANT_VECTOR`, 1-word validity mask) or `slice`
    ///   (`DICTIONARY_VECTOR`, null validity pointer) is **not** flat; calling
    ///   this on a constant vector with `row >= 64` reads past its 8-byte mask.)
    #[must_use]
    pub unsafe fn any_null(&self, row: usize) -> bool {
        let word = row >> 6;
        let bit = 1u64 << (row & 63);
        for col in 0..self.column_count() {
            // SAFETY: `col` is in range by construction and `self.raw` is valid.
            let vec = unsafe { self.vector(col) };
            // SAFETY: `vec` is a valid flat vector from `self` per contract.
            let mask = unsafe { libduckdb_sys::duckdb_vector_get_validity(vec) };
            if !mask.is_null() {
                // SAFETY: `row < self.size()` and `vec` is a flat vector, so
                // `mask.add(word)` is within the validity bitmap allocation.
                if (unsafe { *mask.add(word) } & bit) == 0 {
                    return true;
                }
            }
        }
        false
    }

    /// Marks `output` NULL at every row where any column of this chunk is NULL.
    ///
    /// Each row is nulled through [`VectorWriter::set_null`], so a `STRUCT` or
    /// `ARRAY` output has its fields / elements nulled at that row too, and
    /// `(f(x)).a` on a NULL row reads NULL rather than the value the callback
    /// wrote there.
    ///
    /// # What `DuckDB` actually does with NULLs
    ///
    /// It is natural to read
    /// [`NullHandling::DefaultNullHandling`][crate::types::NullHandling::DefaultNullHandling]
    /// as "`DuckDB` returns NULL for me when an argument is NULL". For a C API
    /// scalar function that is **not** what happens at run time:
    ///
    /// - `CAPIScalarFunction` calls the extension's callback for the whole
    ///   flattened chunk, NULL rows included, and never inspects the result's
    ///   validity.
    /// - `ExpressionExecutor::Execute` then calls `VerifyNullHandling`, which only
    ///   *asserts* that the function already produced NULL wherever an input was
    ///   NULL. Through `DuckDB` 1.5.6 it is compiled **only under `#ifdef DEBUG`**; in
    ///   2.0.0 it is compiled in but runs only after
    ///   `SET debug_verification_mode = 'VERIFY_FUNCTIONS'`, so a default session
    ///   still believes the callback.
    ///
    /// So in any release build of `DuckDB` — which is every build a user runs —
    /// a callback that ignores input validity returns a non-NULL answer for a
    /// NULL input, silently. `SELECT f(NULL)` still looks right, because a
    /// literal NULL is constant-folded before the function is ever called;
    /// the wrong answers only appear once the argument comes from a column.
    /// (Verified against `DuckDB` 1.5.4: a function returning `999` for every
    /// row returned `999`, valid, for a NULL row of a real table.)
    ///
    /// Call this after writing the output, and the SQL-standard behaviour is
    /// restored. Functions that mean to see NULLs — `coalesce`-likes,
    /// `is_null`-likes — should not call it, and should register with
    /// [`NullHandling::SpecialNullHandling`][crate::types::NullHandling::SpecialNullHandling]
    /// so `DuckDB`'s debug assertion does not fire.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::data_chunk::DataChunk;
    /// use quack_rs::vector::VectorWriter;
    ///
    /// quack_rs::scalar_callback!(double_it, |_info, input, output| {
    ///     let chunk = unsafe { DataChunk::from_raw(input) };
    ///     let reader = unsafe { chunk.reader(0) };
    ///     let mut writer = unsafe { VectorWriter::from_vector(output) };
    ///     for row in 0..chunk.size() {
    ///         if unsafe { reader.is_valid(row) } {
    ///             unsafe { writer.write_i64(row, reader.read_i64(row).wrapping_mul(2)) };
    ///         }
    ///     }
    ///     // Without this, `double_it(NULL)` would leave the output row non-NULL.
    ///     unsafe { chunk.propagate_nulls(&mut writer) };
    /// });
    /// ```
    ///
    /// # Safety
    ///
    /// - `output` must write to a vector with at least [`size`][Self::size]
    ///   rows — the output vector of the callback this chunk was passed to.
    /// - The chunk must be a valid input chunk for the current callback, and
    ///   every column vector must be a **flat** vector covering at least
    ///   [`size`][Self::size] rows. (`CONSTANT_VECTOR` has only a 1-word
    ///   validity mask, so calling `propagate_nulls` on one with `size() > 64`
    ///   reads out of bounds; `DICTIONARY_VECTOR` returns a null validity
    ///   pointer.)
    pub unsafe fn propagate_nulls(&self, output: &mut VectorWriter) {
        const STACK_COLS: usize = 16;
        let rows = self.size();
        if rows == 0 {
            return;
        }
        // Collect ONLY non-null input validity mask pointers into a small stack
        // buffer (spilling to a Vec only when > 16 columns simultaneously carry
        // NULLs). When zero input columns have validity masks (the common case),
        // this returns immediately in O(cols) with zero heap allocations (`P3`).
        let col_count = self.column_count();
        let mut stack_masks: [*const u64; STACK_COLS] = [core::ptr::null(); STACK_COLS];
        let mut stack_len = 0usize;
        let mut heap_masks: Vec<*const u64> = Vec::new();

        for col in 0..col_count {
            // SAFETY: `col < col_count` and `self.raw` is a valid chunk.
            let vec = unsafe { self.vector(col) };
            // SAFETY: `vec` is a valid vector from `self`.
            let mask = unsafe { libduckdb_sys::duckdb_vector_get_validity(vec) }.cast_const();
            if !mask.is_null() {
                if heap_masks.is_empty() && stack_len < STACK_COLS {
                    stack_masks[stack_len] = mask;
                    stack_len += 1;
                } else {
                    if heap_masks.is_empty() {
                        heap_masks.reserve(col_count);
                        heap_masks.extend_from_slice(&stack_masks[..stack_len]);
                    }
                    heap_masks.push(mask);
                }
            }
        }

        let masks: &[*const u64] = if heap_masks.is_empty() {
            &stack_masks[..stack_len]
        } else {
            &heap_masks
        };
        if masks.is_empty() {
            return;
        }

        // Word-level bitwise AND across all nullable input masks (64 rows per
        // iteration), preserving any tail bits past `rows` untouched.
        let full_words = rows >> 6;
        let rem_bits = rows & 63;
        for word in 0..full_words {
            let mut valid = u64::MAX;
            for &mask in masks {
                // SAFETY: `word < rows / 64`, so `mask.add(word)` is in bounds.
                valid &= unsafe { *mask.add(word) };
            }
            if valid != u64::MAX {
                // SAFETY: `word` is in bounds and all 64 bits correspond to rows < `rows`.
                unsafe { output.propagate_null_word(word, valid) };
            }
        }
        if rem_bits != 0 {
            let mut valid = u64::MAX;
            for &mask in masks {
                // SAFETY: `full_words` holds the remaining `rem_bits` rows.
                valid &= unsafe { *mask.add(full_words) };
            }
            // Keep tail bits `rem_bits..64` set to 1 so rows >= `rows` are untouched.
            let tail_preserve = u64::MAX << rem_bits;
            valid |= tail_preserve;
            if valid != u64::MAX {
                // SAFETY: every cleared bit lies strictly below `rows`.
                unsafe { output.propagate_null_word(full_words, valid) };
            }
        }
    }

    /// Returns the raw `duckdb_vector` handle for the given column index.
    ///
    /// # Safety
    ///
    /// `col_idx` must be less than [`column_count`][DataChunk::column_count].
    #[inline]
    #[must_use]
    pub unsafe fn vector(&self, col_idx: usize) -> duckdb_vector {
        // SAFETY: self.raw is valid and col_idx is in bounds per caller's contract.
        unsafe { duckdb_data_chunk_get_vector(self.raw, col_idx as idx_t) }
    }

    /// Creates a [`VectorWriter`] for the given column index.
    ///
    /// # Safety
    ///
    /// - `col_idx` must be less than [`column_count`][DataChunk::column_count].
    /// - The chunk must be a writable output chunk (not a read-only input chunk,
    ///   and not a chunk imported from Arrow while it is
    ///   [externally backed](crate::query::OwnedDataChunk::is_externally_backed):
    ///   its columns may be the Arrow producer's buffers).
    /// - The returned value borrows nothing: it must not be used after the
    ///   underlying `duckdb_data_chunk` is destroyed — for an
    ///   [`OwnedDataChunk`](crate::query::OwnedDataChunk), after it is dropped
    ///   or [`reset`](crate::query::OwnedDataChunk::reset), which may replace
    ///   its vectors; in a callback, after the callback returns. It caches pointers into the
    ///   chunk's buffers, so a read afterwards is a use-after-free.
    pub unsafe fn writer(&self, col_idx: usize) -> VectorWriter {
        // SAFETY: `self.vector` needs `col_idx < column_count`, which is this function's
        // first `# Safety` clause; `self.raw` is live for this wrapper's lifetime per
        // `DataChunk::from_raw`'s contract.
        let vec = unsafe { self.vector(col_idx) };
        // SAFETY: vec is a valid writable vector from the output chunk.
        unsafe { VectorWriter::from_vector(vec) }
    }

    /// Creates a [`VectorReader`] for the given column index.
    ///
    /// The reader's row count is set to this chunk's current [`size`][DataChunk::size].
    ///
    /// # Safety
    ///
    /// - `col_idx` must be less than [`column_count`][DataChunk::column_count].
    /// - The column at `col_idx` must be a **flat** vector covering at least
    ///   [`size`][Self::size] rows (not a `CONSTANT_VECTOR` created by
    ///   `reference_value` or a `DICTIONARY_VECTOR` created by `slice`).
    /// - The returned value borrows nothing: it must not be used after the
    ///   underlying `duckdb_data_chunk` is destroyed — for an
    ///   [`OwnedDataChunk`](crate::query::OwnedDataChunk), after it is dropped
    ///   or [`reset`](crate::query::OwnedDataChunk::reset), which may replace
    ///   its vectors; in a callback, after the callback returns. It caches pointers into the
    ///   chunk's buffers, so a read afterwards is a use-after-free.
    ///
    /// Build the reader once per chunk and read every row through it: this
    /// call makes several C API calls, which a `chunk.reader(0).read_i64(row)`
    /// inside the row loop pays on every row (measured at about 6× the cost of
    /// the read itself).
    pub unsafe fn reader(&self, col_idx: usize) -> VectorReader {
        // SAFETY: self.raw is valid; col_idx is in bounds per caller's contract.
        unsafe { VectorReader::new(self.raw, col_idx) }
    }

    /// Creates a [`StructReader`] for a STRUCT column at the given index.
    ///
    /// This is a convenience method that combines [`vector`][Self::vector] with
    /// [`StructReader::new`].
    ///
    /// # Safety
    ///
    /// - `col_idx` must be less than [`column_count`][Self::column_count].
    /// - The column at `col_idx` must be a **flat** STRUCT vector with
    ///   `field_count` fields covering at least [`size`][Self::size] rows (not
    ///   a `CONSTANT_VECTOR` or `DICTIONARY_VECTOR`).
    /// - The returned value borrows nothing: it must not be used after the
    ///   underlying `duckdb_data_chunk` is destroyed — for an
    ///   [`OwnedDataChunk`](crate::query::OwnedDataChunk), after it is dropped
    ///   or [`reset`](crate::query::OwnedDataChunk::reset), which may replace
    ///   its vectors; in a callback, after the callback returns. It caches pointers into the
    ///   chunk's buffers, so a read afterwards is a use-after-free.
    pub unsafe fn struct_reader(&self, col_idx: usize, field_count: usize) -> StructReader {
        // SAFETY: `self.vector` needs `col_idx < column_count`, which is this function's
        // first `# Safety` clause; `self.raw` is live for this wrapper's lifetime per
        // `DataChunk::from_raw`'s contract.
        let vec = unsafe { self.vector(col_idx) };
        // SAFETY: vec is a valid STRUCT vector per caller's contract.
        unsafe { StructReader::new(vec, field_count, self.size()) }
    }

    /// Creates a [`VectorReader`] for a field of a STRUCT column.
    ///
    /// Convenience for accessing a specific field in a STRUCT input column.
    ///
    /// # Safety
    ///
    /// - `col_idx` must be less than [`column_count`][Self::column_count].
    /// - The column at `col_idx` must be a **flat** STRUCT vector covering at
    ///   least [`size`][Self::size] rows (not a `CONSTANT_VECTOR` or
    ///   `DICTIONARY_VECTOR`).
    /// - `field_idx` must be a valid field index within the STRUCT.
    /// - The returned value borrows nothing: it must not be used after the
    ///   underlying `duckdb_data_chunk` is destroyed — for an
    ///   [`OwnedDataChunk`](crate::query::OwnedDataChunk), after it is dropped
    ///   or [`reset`](crate::query::OwnedDataChunk::reset), which may replace
    ///   its vectors; in a callback, after the callback returns. It caches pointers into the
    ///   chunk's buffers, so a read afterwards is a use-after-free.
    pub unsafe fn struct_field_reader(&self, col_idx: usize, field_idx: usize) -> VectorReader {
        // SAFETY: `self.vector` needs `col_idx < column_count`, which is this function's
        // first `# Safety` clause; `self.raw` is live for this wrapper's lifetime per
        // `DataChunk::from_raw`'s contract.
        let vec = unsafe { self.vector(col_idx) };
        // SAFETY: vec is a valid STRUCT vector per caller's contract.
        unsafe { StructVector::field_reader(vec, field_idx, self.size()) }
    }

    /// Creates a [`StructWriter`] for a STRUCT column at the given index.
    ///
    /// This is a convenience method that combines [`vector`][Self::vector] with
    /// [`StructWriter::new`].
    ///
    /// # Safety
    ///
    /// - `col_idx` must be less than [`column_count`][Self::column_count].
    /// - The column at `col_idx` must have a STRUCT type with `field_count` fields.
    /// - The chunk must be a writable output chunk (not one imported from Arrow
    ///   while it is [externally backed](crate::query::OwnedDataChunk::is_externally_backed)).
    /// - The returned value borrows nothing: it must not be used after the
    ///   underlying `duckdb_data_chunk` is destroyed — for an
    ///   [`OwnedDataChunk`](crate::query::OwnedDataChunk), after it is dropped
    ///   or [`reset`](crate::query::OwnedDataChunk::reset), which may replace
    ///   its vectors; in a callback, after the callback returns. It caches pointers into the
    ///   chunk's buffers, so a read afterwards is a use-after-free.
    pub unsafe fn struct_writer(&self, col_idx: usize, field_count: usize) -> StructWriter {
        // SAFETY: `self.vector` needs `col_idx < column_count`, which is this function's
        // first `# Safety` clause; `self.raw` is live for this wrapper's lifetime per
        // `DataChunk::from_raw`'s contract.
        let vec = unsafe { self.vector(col_idx) };
        // SAFETY: vec is a valid STRUCT vector per caller's contract.
        unsafe { StructWriter::new(vec, field_count) }
    }

    /// Creates a [`ChunkWriter`] for this output data chunk.
    ///
    /// The [`ChunkWriter`] counts the rows claimed with
    /// [`next_row()`][ChunkWriter::next_row] and not given back with
    /// [`release_row()`][ChunkWriter::release_row], and calls `set_size` with
    /// that count on drop: every row claimed must be written or given back.
    ///
    /// # Safety
    ///
    /// - This chunk must be a valid, writable output chunk from a table
    ///   function scan callback.
    /// - Every row the writer claims and does not give back must be written in
    ///   every column before it drops, as [`ChunkWriter::new`] requires: an
    ///   unwritten `VARCHAR` or `BLOB` row can point into string memory `DuckDB`
    ///   has released.
    pub unsafe fn into_chunk_writer(self) -> ChunkWriter {
        // SAFETY: self.raw is valid per constructor's contract.
        unsafe { ChunkWriter::new(self.raw) }
    }

    /// Returns the raw `duckdb_data_chunk` handle.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_data_chunk {
        self.raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_of_data_chunk() {
        assert_eq!(
            std::mem::size_of::<DataChunk>(),
            std::mem::size_of::<usize>()
        );
    }
}
