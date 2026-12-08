// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Validity bitmap helpers for `DuckDB` NULL tracking.
//!
//! `DuckDB` tracks NULL values using a packed validity bitmap. Each row's validity
//! is represented by a single bit in a `u64` array. This module provides a safe
//! wrapper that encapsulates the bit manipulation.
//!
//! # Pitfall L4: `ensure_validity_writable`
//!
//! When writing NULL values, `duckdb_vector_get_validity` returns NULL for a
//! vector that has no validity mask yet (the usual state of a vector no NULL
//! has been written to) unless `duckdb_vector_ensure_validity_writable` has
//! been called first — and `duckdb_validity_set_row_invalid` silently ignores a
//! NULL mask, so the NULL would be dropped.
//! [`ValidityBitmap::ensure_writable`] wraps this requirement so it cannot be
//! forgotten.

use libduckdb_sys::{
    duckdb_vector, duckdb_vector_ensure_validity_writable, duckdb_vector_get_validity, idx_t,
};

/// Clears bits `[start, end)` in `mask` (marking those rows NULL) using
/// word-level `u64` operations (`P6`).
///
/// # Safety
///
/// If `start < end` and `mask` is non-null, `mask` must be writable for words
/// `(start >> 6)..=((end - 1) >> 6)`.
#[inline]
pub(crate) unsafe fn bitmap_clear_range(mask: *mut u64, start: usize, end: usize) {
    if start >= end || mask.is_null() {
        return;
    }
    let first_word = start >> 6;
    let last_word = (end - 1) >> 6;
    let first_bit = start & 63;
    let last_bit = (end - 1) & 63;
    let head_mask = u64::MAX << first_bit;
    let tail_mask = u64::MAX >> (63 - last_bit);
    if first_word == last_word {
        let bits = head_mask & tail_mask;
        // SAFETY: `first_word` is in bounds per caller's contract.
        unsafe { *mask.add(first_word) &= !bits };
    } else {
        // SAFETY: `first_word..=last_word` are in bounds per caller's contract.
        unsafe {
            *mask.add(first_word) &= !head_mask;
            for w in (first_word + 1)..last_word {
                *mask.add(w) = 0;
            }
            *mask.add(last_word) &= !tail_mask;
        }
    }
}

/// Sets bits `[start, end)` in `mask` (marking those rows valid) using
/// word-level `u64` operations (`P6`).
///
/// # Safety
///
/// If `start < end` and `mask` is non-null, `mask` must be writable for words
/// `(start >> 6)..=((end - 1) >> 6)`.
#[inline]
pub(crate) unsafe fn bitmap_set_range(mask: *mut u64, start: usize, end: usize) {
    if start >= end || mask.is_null() {
        return;
    }
    let first_word = start >> 6;
    let last_word = (end - 1) >> 6;
    let first_bit = start & 63;
    let last_bit = (end - 1) & 63;
    let head_mask = u64::MAX << first_bit;
    let tail_mask = u64::MAX >> (63 - last_bit);
    if first_word == last_word {
        let bits = head_mask & tail_mask;
        // SAFETY: `first_word` is in bounds per caller's contract.
        unsafe { *mask.add(first_word) |= bits };
    } else {
        // SAFETY: `first_word..=last_word` are in bounds per caller's contract.
        unsafe {
            *mask.add(first_word) |= head_mask;
            for w in (first_word + 1)..last_word {
                *mask.add(w) = u64::MAX;
            }
            *mask.add(last_word) |= tail_mask;
        }
    }
}

/// A wrapper around a `DuckDB` validity bitmap for reading or writing NULL flags.
///
/// Obtain a writable instance via [`ValidityBitmap::ensure_writable`]. For
/// read-only access, use [`ValidityBitmap::get_read_only`].
///
/// # Safety invariants
///
/// The underlying `duckdb_vector` must remain valid for the lifetime `'v` of
/// this wrapper. Do not call `duckdb_destroy_data_chunk` while a `ValidityBitmap`
/// that references the vector is live.
#[derive(Debug)]
pub struct ValidityBitmap<'v> {
    validity: *mut u64,
    _phantom: std::marker::PhantomData<&'v mut duckdb_vector>,
}

impl ValidityBitmap<'_> {
    /// Ensures the validity bitmap is writable and returns a [`ValidityBitmap`].
    ///
    /// This calls `duckdb_vector_ensure_validity_writable` before
    /// `duckdb_vector_get_validity`, which is required before writing NULL flags.
    ///
    /// # Pitfall L4
    ///
    /// Calling `duckdb_vector_get_validity` without first calling
    /// `duckdb_vector_ensure_validity_writable` returns NULL when the vector
    /// has no mask yet, and NULLs written through that are silently dropped.
    ///
    /// # Safety
    ///
    /// `vector` must be a valid `DuckDB` vector handle obtained from a data chunk
    /// within the current callback invocation. The vector must not be destroyed
    /// while the returned `ValidityBitmap` is live. If `vector` lies inside the
    /// child of a `LIST` or `MAP` vector — is that child, or a STRUCT field or
    /// ARRAY element vector below it with no other `LIST` or `MAP` in between —
    /// the bitmap must not be used after that `LIST` or `MAP` is grown with a
    /// `reserve`, which reallocates the validity buffer of every such vector.
    pub unsafe fn ensure_writable(vector: duckdb_vector) -> Self {
        // SAFETY: `vector` is a valid DuckDB vector handle. This call marks the
        // vector's validity buffer as writable and allocates it if it doesn't exist.
        unsafe { duckdb_vector_ensure_validity_writable(vector) };
        // SAFETY: The bitmap was just ensured to be writable and allocated.
        let validity = unsafe { duckdb_vector_get_validity(vector) };
        Self {
            validity,
            _phantom: std::marker::PhantomData,
        }
    }

    /// Gets the validity bitmap for read-only NULL checks.
    ///
    /// # Safety
    ///
    /// `vector` must be a valid `DuckDB` vector handle. The returned pointer may
    /// be null if the vector has no validity bitmap (all rows are valid).
    pub unsafe fn get_read_only(vector: duckdb_vector) -> Self {
        // SAFETY: Caller guarantees `vector` is valid.
        let validity = unsafe { duckdb_vector_get_validity(vector) };
        Self {
            validity,
            _phantom: std::marker::PhantomData,
        }
    }

    /// Returns `true` if the row at `idx` is valid (non-NULL).
    ///
    /// If the validity bitmap pointer is null (all rows are valid), always returns
    /// `true`.
    ///
    /// # Safety
    ///
    /// `idx` must be less than the number of rows in the vector.
    #[inline]
    pub unsafe fn row_is_valid(&self, idx: idx_t) -> bool {
        if self.validity.is_null() {
            return true;
        }
        let Ok(row) = usize::try_from(idx) else {
            return false;
        };
        // SAFETY: `validity` is non-null and `row` is in bounds per caller's contract;
        // `duckdb.h` guarantees bit `row % 64` of word `row / 64` is 1 iff valid.
        unsafe { (*self.validity.add(row >> 6) >> (row & 63)) & 1 != 0 }
    }

    /// Marks the row at `idx` as NULL (invalid).
    ///
    /// This touches only this one mask. For a `STRUCT` or `ARRAY` vector, use
    /// [`VectorWriter::set_null`][crate::vector::VectorWriter::set_null]
    /// instead, which also nulls the children as `DuckDB` expects.
    ///
    /// # Safety
    ///
    /// - This bitmap must have been created via [`ensure_writable`][ValidityBitmap::ensure_writable].
    /// - `idx` must be less than the number of rows in the vector.
    #[inline]
    pub unsafe fn set_row_invalid(&mut self, idx: idx_t) {
        debug_assert!(
            !self.validity.is_null(),
            "set_row_invalid called on a non-writable bitmap"
        );
        if self.validity.is_null() {
            return;
        }
        if let Ok(row) = usize::try_from(idx) {
            // SAFETY: Bitmap is writable (ensured in constructor) and row is in bounds.
            unsafe { *self.validity.add(row >> 6) &= !(1_u64 << (row & 63)) };
        }
    }

    /// Marks the row at `idx` as valid (non-NULL).
    ///
    /// # Safety
    ///
    /// - This bitmap must have been created via [`ensure_writable`][ValidityBitmap::ensure_writable].
    /// - `idx` must be less than the number of rows in the vector.
    #[inline]
    pub unsafe fn set_row_valid(&mut self, idx: idx_t) {
        debug_assert!(
            !self.validity.is_null(),
            "set_row_valid called on a non-writable bitmap"
        );
        if self.validity.is_null() {
            return;
        }
        if let Ok(row) = usize::try_from(idx) {
            // SAFETY: Bitmap is writable and row is in bounds.
            unsafe { *self.validity.add(row >> 6) |= 1_u64 << (row & 63) };
        }
    }

    /// Marks every row in `range` as NULL (invalid) using word-level bit ops (`P6`).
    ///
    /// # Safety
    ///
    /// - This bitmap must have been created via [`ensure_writable`][Self::ensure_writable].
    /// - Every index in `range` must be within the vector's capacity.
    #[inline]
    pub unsafe fn set_range_invalid(&mut self, range: core::ops::Range<usize>) {
        // SAFETY: forwarded under caller's contract.
        unsafe { bitmap_clear_range(self.validity, range.start, range.end) };
    }

    /// Marks every row in `range` as valid using word-level bit ops (`P6`).
    ///
    /// # Safety
    ///
    /// - This bitmap must have been created via [`ensure_writable`][Self::ensure_writable].
    /// - Every index in `range` must be within the vector's capacity.
    #[inline]
    pub unsafe fn set_range_valid(&mut self, range: core::ops::Range<usize>) {
        // SAFETY: forwarded under caller's contract.
        unsafe { bitmap_set_range(self.validity, range.start, range.end) };
    }

    /// Returns the raw validity bitmap pointer.
    ///
    /// This is an escape hatch for code that needs direct bitmap access.
    /// Prefer the safe methods on this type when possible.
    #[must_use]
    #[inline]
    pub const fn as_raw(&self) -> *mut u64 {
        self.validity
    }
}

#[cfg(test)]
mod tests {
    // Note: validity bitmap tests that require a real DuckDB vector are in
    // tests/ffi_roundtrip/validity_api.rs and nested_validity.rs. Unit tests
    // here cover the struct size and null-bitmap logic.

    #[test]
    fn read_only_with_null_ptr() {
        // When the validity pointer is null, all rows are considered valid.
        use super::ValidityBitmap;
        use libduckdb_sys::duckdb_vector;
        // We cannot easily construct a real vector here without a full DuckDB connection,
        // but we can test the null-pointer code path using get_read_only on a null vector.
        // This is a known-unsafe call but acceptable in a controlled test.
        // Instead, test the invariant: if validity ptr is null, row_is_valid returns true.
        let bm = ValidityBitmap {
            validity: std::ptr::null_mut(),
            _phantom: std::marker::PhantomData::<&mut duckdb_vector>,
        };
        // SAFETY: idx 0 is vacuously valid when bitmap is null.
        assert!(unsafe { bm.row_is_valid(0) });
    }

    #[test]
    fn bitmap_clear_and_set_range_match_bit_oracle() {
        use super::{bitmap_clear_range, bitmap_set_range};

        let boundaries = [0, 1, 2, 62, 63, 64, 65, 127, 128, 129, 191, 192];
        for &start in &boundaries {
            for &end in &boundaries {
                if start > end {
                    continue;
                }
                let mut words = [u64::MAX; 3];
                // SAFETY: `words` covers 192 bits.
                unsafe { bitmap_clear_range(words.as_mut_ptr(), start, end) };
                for bit in 0..192 {
                    let got = (words[bit >> 6] >> (bit & 63)) & 1 != 0;
                    let expected = !(start..end).contains(&bit);
                    assert_eq!(got, expected, "clear [{start}..{end}) bit {bit}");
                }

                let mut words = [0_u64; 3];
                // SAFETY: `words` covers 192 bits.
                unsafe { bitmap_set_range(words.as_mut_ptr(), start, end) };
                for bit in 0..192 {
                    let got = (words[bit >> 6] >> (bit & 63)) & 1 != 0;
                    let expected = (start..end).contains(&bit);
                    assert_eq!(got, expected, "set [{start}..{end}) bit {bit}");
                }
            }
        }
    }
}
