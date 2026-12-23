// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Safe typed writing to `DuckDB` result vectors.
//!
//! [`VectorWriter`] provides safe methods for writing typed values and NULL
//! flags to a `DuckDB` output vector from within a `finalize` callback.
//!
//! # Pitfall L4: `ensure_validity_writable`
//!
//! When writing NULL values, you must call `duckdb_vector_ensure_validity_writable`
//! before `duckdb_vector_get_validity`. A vector with no NULLs yet usually has no
//! validity mask at all, and then `get_validity` returns NULL; the
//! `duckdb_validity_set_row_*` functions return early on a NULL mask, so the
//! NULL is **silently dropped** and the row reads back as a valid value.
//!
//! [`VectorWriter::set_null`] calls `ensure_validity_writable` automatically.
//!
//! # NULLs in nested vectors
//!
//! Marking a `STRUCT` or `ARRAY` row NULL also marks its children NULL — every
//! field of the struct row, every element of the array row, recursively —
//! exactly as `DuckDB`'s internal `FlatVector::SetNull` does. Without that,
//! `struct_extract(s, 'a')` on a NULL row returns whatever was last written to
//! field `a`. `LIST` and `MAP` children are not touched, matching `DuckDB`.

use libduckdb_sys::{
    duckdb_vector, duckdb_vector_assign_string_element_len, duckdb_vector_ensure_validity_writable,
    duckdb_vector_get_data, duckdb_vector_get_validity, idx_t,
};

use super::nested_null::{self, NullTarget};
use super::string::check_string_len;
use super::validity::bitmap_clear_range;
use crate::error::ExtensionError;

/// Maximum string/blob length stored inline inside `duckdb_string_t.value.inlined`.
const INLINE_STRING_MAX: usize = 12;

/// Tag bit in [`VectorWriter::nulls`] indicating a heap-allocated
/// [`NestedNullState`] (only used for `STRUCT` / `ARRAY` vectors that write a
/// NULL; primitive/flat/LIST/MAP vectors store the `*mut u64` validity mask
/// directly with tag `0` and zero heap allocation).
const NESTED_TAG: usize = 1;

/// Heap state allocated only when a `STRUCT` or `ARRAY` writer resolves
/// descendant validity masks (`P6`).
#[derive(Debug)]
struct NestedNullState {
    validity: *mut u64,
    children: Box<[NullTarget]>,
}

/// A typed writer for a `DuckDB` output vector in a `finalize` callback.
///
/// # Example
///
/// ```rust,no_run
/// use quack_rs::vector::VectorWriter;
/// use libduckdb_sys::duckdb_vector;
///
/// // Inside finalize:
/// // let mut writer = unsafe { VectorWriter::new(result_vector) };
/// // for row in 0..count {
/// //     if let Some(val) = compute_result(row) {
/// //         unsafe { writer.write_i64(row, val) };
/// //     } else {
/// //         unsafe { writer.set_null(row) };
/// //     }
/// // }
/// ```
pub struct VectorWriter {
    vector: duckdb_vector,
    data: *mut u8,
    /// Compact 1-word lazily-resolved NULL state (`P6`):
    /// - `null`: validity not yet ensured.
    /// - non-null with `(addr & NESTED_TAG) == 0`: flat/primitive/LIST/MAP
    ///   `*mut u64` validity mask directly (zero heap allocation).
    /// - non-null with `(addr & NESTED_TAG) == NESTED_TAG`: tagged pointer to
    ///   an owned `Box<NestedNullState>` freed in `Drop`.
    nulls: *mut u8,
}

impl core::fmt::Debug for VectorWriter {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("VectorWriter")
            .field("vector", &self.vector)
            .field("data", &self.data)
            .field("nulls", &self.nulls)
            .finish()
    }
}

impl Drop for VectorWriter {
    fn drop(&mut self) {
        if !self.nulls.is_null() && (self.nulls.addr() & NESTED_TAG) == NESTED_TAG {
            #[allow(
                clippy::cast_ptr_alignment,
                reason = "tagged pointer was created from Box::into_raw(Box<NestedNullState>) with NestedNullState alignment"
            )]
            let ptr = self
                .nulls
                .map_addr(|a| a & !NESTED_TAG)
                .cast::<NestedNullState>();
            // SAFETY: tagged pointer was created via `Box::into_raw(Box<NestedNullState>)`
            // in `resolve_null_state` and is owned uniquely by `self`.
            drop(unsafe { Box::from_raw(ptr) });
            self.nulls = core::ptr::null_mut();
        }
    }
}

impl VectorWriter {
    /// Creates a new `VectorWriter` for the given result vector.
    ///
    /// # Safety
    ///
    /// `vector` must be a valid, flat `DuckDB` output vector obtained in a `finalize`
    /// callback. The vector must not be destroyed while this writer is live.
    pub unsafe fn new(vector: duckdb_vector) -> Self {
        // SAFETY: Caller guarantees vector is valid.
        let data = unsafe { duckdb_vector_get_data(vector) }.cast::<u8>();
        Self {
            vector,
            data,
            nulls: core::ptr::null_mut(),
        }
    }

    /// Creates a `VectorWriter` directly from a raw `duckdb_vector` handle.
    ///
    /// Use this when you need to write into a child vector (e.g., a STRUCT field
    /// or LIST element vector) obtained from
    /// [`StructVector::get_child`][crate::vector::complex::StructVector::get_child] or
    /// [`ListVector::get_child`][crate::vector::complex::ListVector::get_child].
    ///
    /// # Safety
    ///
    /// `vector` must be a flat, writable `duckdb_vector`. The vector must not be
    /// destroyed while this writer is live. If `vector` lies inside the child
    /// of a `LIST` or `MAP` vector — is that child, or a STRUCT field or ARRAY
    /// element vector below it with no other `LIST` or `MAP` in between — the
    /// writer must not be used after that `LIST` or `MAP` is grown with a
    /// `reserve`: growing reallocates the data and validity buffers of every
    /// such vector, and the writer caches pointers to both. (Measured by
    /// `tests/ffi_roundtrip/nested_reserve.rs`.)
    pub unsafe fn from_vector(vector: duckdb_vector) -> Self {
        // SAFETY: caller guarantees vector is valid.
        let data = unsafe { duckdb_vector_get_data(vector) }.cast::<u8>();
        Self {
            vector,
            data,
            nulls: core::ptr::null_mut(),
        }
    }

    /// Writes an `i8` (TINYINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TINYINT` type.
    #[inline]
    pub const unsafe fn write_i8(&mut self, idx: usize, value: i8) {
        // SAFETY: data points to a valid writable TINYINT array. idx is in bounds.
        unsafe { core::ptr::write_unaligned(self.data.add(idx).cast::<i8>(), value) };
    }

    /// Writes an `i16` (SMALLINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_i16(&mut self, idx: usize, value: i16) {
        // SAFETY: 2-byte aligned write to valid SMALLINT vector.
        unsafe { core::ptr::write_unaligned(self.data.add(idx * 2).cast::<i16>(), value) };
    }

    /// Writes an `i32` (INTEGER) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_i32(&mut self, idx: usize, value: i32) {
        // SAFETY: 4-byte aligned write to valid INTEGER vector.
        unsafe { core::ptr::write_unaligned(self.data.add(idx * 4).cast::<i32>(), value) };
    }

    /// Writes an `i64` (BIGINT / TIMESTAMP) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_i64(&mut self, idx: usize, value: i64) {
        // SAFETY: 8-byte aligned write to valid BIGINT vector.
        unsafe { core::ptr::write_unaligned(self.data.add(idx * 8).cast::<i64>(), value) };
    }

    /// Writes a `u8` (UTINYINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_u8(&mut self, idx: usize, value: u8) {
        // SAFETY: 1-byte write to valid UTINYINT vector.
        unsafe { *self.data.add(idx) = value };
    }

    /// Writes a `u32` (UINTEGER) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_u32(&mut self, idx: usize, value: u32) {
        // SAFETY: 4-byte aligned write to valid UINTEGER vector.
        unsafe { core::ptr::write_unaligned(self.data.add(idx * 4).cast::<u32>(), value) };
    }

    /// Writes a `u64` (UBIGINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_u64(&mut self, idx: usize, value: u64) {
        // SAFETY: 8-byte aligned write to valid UBIGINT vector.
        unsafe { core::ptr::write_unaligned(self.data.add(idx * 8).cast::<u64>(), value) };
    }

    /// Writes an `f32` (FLOAT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_f32(&mut self, idx: usize, value: f32) {
        // SAFETY: 4-byte aligned write to valid FLOAT vector.
        unsafe { core::ptr::write_unaligned(self.data.add(idx * 4).cast::<f32>(), value) };
    }

    /// Writes an `f64` (DOUBLE) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_f64(&mut self, idx: usize, value: f64) {
        // SAFETY: 8-byte aligned write to valid DOUBLE vector.
        unsafe { core::ptr::write_unaligned(self.data.add(idx * 8).cast::<f64>(), value) };
    }

    /// Writes a `bool` (BOOLEAN) value at row `idx`.
    ///
    /// Booleans are stored as a single byte: `1` for `true`, `0` for `false`.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `BOOLEAN` type.
    #[inline]
    pub unsafe fn write_bool(&mut self, idx: usize, value: bool) {
        // SAFETY: BOOLEAN stored as 1 byte.
        unsafe { *self.data.add(idx) = u8::from(value) };
    }

    /// Writes an `i128` (HUGEINT) value at row `idx`.
    ///
    /// `DuckDB` stores HUGEINT as `{ lower: u64, upper: i64 }`, `lower` first,
    /// each in the target's byte order: 16 bytes per value.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `HUGEINT` type.
    #[inline]
    pub const unsafe fn write_i128(&mut self, idx: usize, value: i128) {
        // SAFETY: HUGEINT = { lower: u64, upper: i64 } = 16 bytes.
        let base = unsafe { self.data.add(idx * 16) };
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "splitting i128 into DuckDB's low u64 and high i64 halves"
        )]
        let lower = value as u64;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "upper 64 bits of i128 fit exactly into i64"
        )]
        let upper = (value >> 64) as i64;
        // SAFETY: `base` and `base + 8` are the `lower`/`upper` halves of row
        // `idx`'s 16-byte `duckdb_hugeint` ({uint64_t lower; int64_t upper},
        // duckdb.h) in `self.data`, the flat data buffer the constructor's contract
        // keeps valid. Both 8-byte writes stay in bounds because `idx` is within
        // the vector's capacity (`# Safety` clause 1) and a HUGEINT vector (clause
        // 2) stores 16 bytes per row; `write_unaligned` needs no alignment.
        unsafe {
            core::ptr::write_unaligned(base.cast::<u64>(), lower);
            core::ptr::write_unaligned(base.add(8).cast::<i64>(), upper);
        }
    }

    /// Writes a `u16` (USMALLINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`write_i8`][Self::write_i8].
    #[inline]
    pub const unsafe fn write_u16(&mut self, idx: usize, value: u16) {
        // SAFETY: 2-byte aligned write to valid USMALLINT vector.
        unsafe { core::ptr::write_unaligned(self.data.add(idx * 2).cast::<u16>(), value) };
    }

    /// Writes a VARCHAR string value at row `idx`.
    ///
    /// This uses `duckdb_vector_assign_string_element_len` which handles both
    /// the inline (≤12 bytes) and pointer (>12 bytes) storage formats
    /// automatically. `DuckDB` manages the memory for the string data.
    ///
    /// # Panics
    ///
    /// Panics if `value` is longer than
    /// [`MAX_STRING_LEN`][crate::vector::string::MAX_STRING_LEN] (4 GiB − 1),
    /// the most a `DuckDB` string can hold. Writing it anyway would store the
    /// length modulo 2^32 — a silently truncated value. Inside
    /// [`scalar_callback!`][crate::scalar_callback] and the typed scalar
    /// constructors the panic becomes a SQL error; use
    /// [`try_write_varchar`][Self::try_write_varchar] to handle it yourself.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `VARCHAR` type.
    pub unsafe fn write_varchar(&mut self, idx: usize, value: &str) {
        // SAFETY: forwarded from this method's own contract.
        if let Err(e) = unsafe { self.try_write_varchar(idx, value) } {
            panic!("write_varchar: {e}");
        }
    }

    /// Writes a VARCHAR string value at row `idx`, or returns an error — writing
    /// nothing — if `value` is longer than
    /// [`MAX_STRING_LEN`][crate::vector::string::MAX_STRING_LEN].
    ///
    /// # Errors
    ///
    /// Returns an error if `value.len()` exceeds `MAX_STRING_LEN`.
    ///
    /// # Safety
    ///
    /// See [`write_varchar`][Self::write_varchar].
    pub unsafe fn try_write_varchar(
        &mut self,
        idx: usize,
        value: &str,
    ) -> Result<(), ExtensionError> {
        // SAFETY: `value` is valid UTF-8 (`&str`), forwarded from this method's contract.
        unsafe { self.try_assign_string(idx, value.as_bytes(), true) }
    }

    /// Stores `bytes` as the `duckdb_string_t` at row `idx` after checking its
    /// length (`P2`).
    ///
    /// Strings/blobs of at most 12 bytes are written directly into the
    /// 16-byte inline `duckdb_string_t` slot with zero FFI overhead (big-endian
    /// safe). Longer `VARCHAR` values use
    /// `duckdb_unsafe_vector_assign_string_element_len` under `duckdb-1-5`
    /// (skipping redundant UTF-8 re-validation for Rust `&str`).
    ///
    /// # Safety
    ///
    /// `idx` must be within the vector's capacity, and the vector must be
    /// `VARCHAR` (when `trusted_utf8` is `true`, `bytes` must be valid UTF-8),
    /// `BLOB`, `BIT`, `BIGNUM`, or `GEOMETRY`.
    unsafe fn try_assign_string(
        &mut self,
        idx: usize,
        bytes: &[u8],
        trusted_utf8: bool,
    ) -> Result<(), ExtensionError> {
        check_string_len(bytes.len())?;
        if bytes.len() <= INLINE_STRING_MAX && !self.data.is_null() {
            let mut slot = [0_u8; 16];
            #[allow(
                clippy::cast_possible_truncation,
                reason = "bytes.len() <= 12 always fits in u32"
            )]
            let len = bytes.len() as u32;
            slot[..4].copy_from_slice(&len.to_ne_bytes());
            slot[4..4 + bytes.len()].copy_from_slice(bytes);
            // SAFETY: `self.data` is a flat 16-byte `duckdb_string_t` array and
            // `idx` is within vector capacity per caller's contract. Writing the
            // native-endian `length` + inline bytes with zeroed trailing padding
            // matches `duckdb_string_t.value.inlined` on both little-endian and
            // big-endian targets.
            unsafe {
                core::ptr::copy_nonoverlapping(slot.as_ptr(), self.data.add(idx * 16), 16);
            }
            return Ok(());
        }
        #[cfg(feature = "duckdb-1-5")]
        if trusted_utf8 {
            // SAFETY: `self.vector` is valid, `idx` is in bounds, `bytes` is
            // already valid UTF-8 (`&str`), and `bytes.len() <= MAX_STRING_LEN`.
            unsafe {
                libduckdb_sys::duckdb_unsafe_vector_assign_string_element_len(
                    self.vector,
                    idx as idx_t,
                    bytes.as_ptr().cast::<std::os::raw::c_char>(),
                    bytes.len() as idx_t,
                );
            }
            return Ok(());
        }
        let _ = trusted_utf8;
        // SAFETY: self.vector is valid and idx in bounds per the caller's
        // contract; the length fits in `u32`, so DuckDB's narrowing is exact.
        unsafe {
            duckdb_vector_assign_string_element_len(
                self.vector,
                idx as idx_t,
                bytes.as_ptr().cast::<std::os::raw::c_char>(),
                bytes.len() as idx_t,
            );
        }
        Ok(())
    }

    /// Writes a `DATE` value at row `idx` as days since the Unix epoch.
    ///
    /// `DuckDB` stores DATE as a 4-byte `i32`. This is a semantic alias for
    /// [`write_i32`][Self::write_i32].
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `DATE` type.
    #[inline]
    pub const unsafe fn write_date(&mut self, idx: usize, days_since_epoch: i32) {
        // SAFETY: DATE is stored as i32.
        unsafe { self.write_i32(idx, days_since_epoch) };
    }

    /// Writes a `TIMESTAMP` value at row `idx` as microseconds since the Unix epoch.
    ///
    /// `DuckDB` stores TIMESTAMP as an 8-byte `i64`. This is a semantic alias for
    /// [`write_i64`][Self::write_i64]. The value is not range-checked: one below
    /// `DuckDB`'s earliest timestamp (other than `-infinity`, `-i64::MAX`) makes
    /// every later cast or rendering of the row fail with "Date out of range in
    /// timestamp conversion". The same holds for the other timestamp writers.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIMESTAMP` type.
    #[inline]
    pub const unsafe fn write_timestamp(&mut self, idx: usize, micros_since_epoch: i64) {
        // SAFETY: TIMESTAMP is stored as i64.
        unsafe { self.write_i64(idx, micros_since_epoch) };
    }

    /// Writes a `TIME` value at row `idx` as microseconds since midnight.
    ///
    /// `DuckDB` stores TIME as an 8-byte `i64`. This is a semantic alias for
    /// [`write_i64`][Self::write_i64].
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIME` type.
    /// - `micros_since_midnight` must be in `0..=86_400_000_000` (`00:00:00`
    ///   to `24:00:00`). `DuckDB` does not check a `TIME` it reads back: when
    ///   it renders one, `i64::MIN` crashes the process (a segfault in
    ///   `Time::Convert`, checked on 1.5.5), `i64::MAX` raises an internal
    ///   error, and `-1` renders as `00:00:00.00000/`.
    #[inline]
    pub const unsafe fn write_time(&mut self, idx: usize, micros_since_midnight: i64) {
        // SAFETY: TIME is stored as i64.
        unsafe { self.write_i64(idx, micros_since_midnight) };
    }

    /// Writes an INTERVAL value at row `idx`.
    ///
    /// `DuckDB` stores INTERVAL as `{ months: i32, days: i32, micros: i64 }` in a
    /// 16-byte layout. This method writes all three components at the correct offsets.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `INTERVAL` type.
    #[inline]
    pub const unsafe fn write_interval(
        &mut self,
        idx: usize,
        value: crate::interval::DuckInterval,
    ) {
        // SAFETY: INTERVAL = { months: i32 @ 0, days: i32 @ 4, micros: i64 @ 8 } = 16 bytes.
        let base = unsafe { self.data.add(idx * 16) };
        // SAFETY: `base`, `base + 4` and `base + 8` are the `months`, `days` and
        // `micros` fields of row `idx`'s 16-byte `duckdb_interval` ({int32_t;
        // int32_t; int64_t}, duckdb.h) in `self.data`, the flat data buffer the
        // constructor's contract keeps valid. All writes stay in bounds because
        // `idx` is within the vector's capacity (`# Safety` clause 1) and an
        // INTERVAL vector (clause 2) stores 16 bytes per row; `write_unaligned`
        // needs no alignment.
        unsafe {
            core::ptr::write_unaligned(base.cast::<i32>(), value.months);
            core::ptr::write_unaligned(base.add(4).cast::<i32>(), value.days);
            core::ptr::write_unaligned(base.add(8).cast::<i64>(), value.micros);
        }
    }

    /// Writes a `BLOB` (binary) value at row `idx`.
    ///
    /// This uses the same underlying storage as VARCHAR — `DuckDB` stores BLOBs
    /// using `duckdb_vector_assign_string_element_len`, which copies the data.
    ///
    /// # Panics
    ///
    /// Panics if `value` is longer than
    /// [`MAX_STRING_LEN`][crate::vector::string::MAX_STRING_LEN]; see
    /// [`write_varchar`][Self::write_varchar]. Use
    /// [`try_write_blob`][Self::try_write_blob] to handle it yourself.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `BLOB` type.
    pub unsafe fn write_blob(&mut self, idx: usize, value: &[u8]) {
        // SAFETY: forwarded from this method's own contract.
        if let Err(e) = unsafe { self.try_write_blob(idx, value) } {
            panic!("write_blob: {e}");
        }
    }

    /// Writes a `BLOB` value at row `idx`, or returns an error — writing
    /// nothing — if `value` is longer than
    /// [`MAX_STRING_LEN`][crate::vector::string::MAX_STRING_LEN].
    ///
    /// # Errors
    ///
    /// Returns an error if `value.len()` exceeds `MAX_STRING_LEN`.
    ///
    /// # Safety
    ///
    /// See [`write_blob`][Self::write_blob].
    pub unsafe fn try_write_blob(
        &mut self,
        idx: usize,
        value: &[u8],
    ) -> Result<(), ExtensionError> {
        // SAFETY: forwarded from this method's own contract.
        unsafe { self.try_assign_string(idx, value, false) }
    }

    /// Writes a `TIME_NS` value at row `idx` as nanoseconds since midnight
    /// (`DuckDB` 1.5.0+).
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIME_NS` type.
    #[inline]
    pub const unsafe fn write_time_ns(&mut self, idx: usize, nanos_since_midnight: i64) {
        // SAFETY: TIME_NS is stored as i64 nanoseconds since midnight.
        unsafe { self.write_i64(idx, nanos_since_midnight) };
    }

    /// Writes a Well-Known Binary (`WKB`) payload into a `GEOMETRY` vector at
    /// row `idx` (`DuckDB` 1.5.3+).
    ///
    /// # Errors
    ///
    /// Returns an error if `wkb.len()` exceeds
    /// [`MAX_STRING_LEN`][crate::vector::string::MAX_STRING_LEN].
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `GEOMETRY` type and `wkb` must be valid WKB.
    #[inline]
    pub unsafe fn try_write_wkb(&mut self, idx: usize, wkb: &[u8]) -> Result<(), ExtensionError> {
        // SAFETY: GEOMETRY stores WKB in `duckdb_string_t`.
        unsafe { self.try_assign_string(idx, wkb, false) }
    }

    /// Panicking alias for [`try_write_wkb`][Self::try_write_wkb].
    ///
    /// # Panics
    ///
    /// Panics if [`try_write_wkb`][Self::try_write_wkb] returns an error (for
    /// example, if `wkb.len()` exceeds
    /// [`MAX_STRING_LEN`][crate::vector::string::MAX_STRING_LEN]).
    ///
    /// # Safety
    ///
    /// See [`try_write_wkb`][Self::try_write_wkb].
    #[inline]
    pub unsafe fn write_wkb(&mut self, idx: usize, wkb: &[u8]) {
        // SAFETY: forwarded from caller's contract.
        if let Err(e) = unsafe { self.try_write_wkb(idx, wkb) } {
            panic!("write_wkb: {e}");
        }
    }

    /// Writes a raw `BIT` payload (leading padding byte `0..=7` followed by bit
    /// bytes) at row `idx`. The first data byte must have all its high
    /// padding bits set, as in `[5, 0xff]` for SQL `'111'::BIT`. `DuckDB` uses
    /// those bits for equality, joins and bit counts. An error leaves the
    /// destination unchanged.
    ///
    /// # Errors
    ///
    /// Returns an error if `bytes` has invalid `BIT` layout (empty, padding
    /// byte `>= 8`, missing data or noncanonical padding) or exceeds
    /// [`MAX_STRING_LEN`][crate::vector::string::MAX_STRING_LEN].
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `BIT` type.
    pub unsafe fn try_write_bit(&mut self, idx: usize, bytes: &[u8]) -> Result<(), ExtensionError> {
        if !canonical_bit(bytes) {
            return Err(ExtensionError::new(
                "write_bit: invalid BIT payload layout (need padding 0..=7 and data with high padding bits set)",
            ));
        }
        // SAFETY: BIT stores its padding byte + bit payload in `duckdb_string_t`.
        unsafe { self.try_assign_string(idx, bytes, false) }
    }

    /// Writes a raw `BIGNUM` (`VARINT`) binary payload at row `idx`.
    ///
    /// # Errors
    ///
    /// Rejects malformed encodings before writing. A positive value has a
    /// three-byte big-endian header with bit 23 set and the magnitude length
    /// in the low 23 bits, followed by that many big-endian bytes. Zero is
    /// `[0x80, 0, 1, 0]`. Leading zero bytes and negative zero are invalid.
    /// Negative values complement every byte of the positive encoding.
    /// The string storage length limit alone cannot validate this layout.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `BIGNUM` (`VARINT`) type.
    pub unsafe fn try_write_bignum(
        &mut self,
        idx: usize,
        bytes: &[u8],
    ) -> Result<(), ExtensionError> {
        if !canonical_bignum(bytes) {
            return Err(ExtensionError::new(
                "write_bignum: expected a three-byte header and a canonical BIGNUM magnitude",
            ));
        }
        // SAFETY: BIGNUM stores its encoded payload in `duckdb_string_t`.
        unsafe { self.try_assign_string(idx, bytes, false) }
    }

    /// Writes an `ENUM` dictionary index `code` at row `idx`, selecting the
    /// physical integer width (`u8`, `u16`, or `u32`) from `dict_size` to match
    /// `DuckDB`'s `EnumType::GetPhysicalType`.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `ENUM` type with dictionary size `dict_size` and
    ///   `code < dict_size`.
    #[inline]
    pub const unsafe fn write_enum(&mut self, idx: usize, dict_size: u32, code: u32) {
        #[allow(
            clippy::cast_possible_truncation,
            reason = "caller guarantees code < dict_size, matching DuckDB's enum physical width"
        )]
        // SAFETY: physical enum width follows DuckDB's thresholds (<= u8::MAX -> u8,
        // <= u16::MAX -> u16, otherwise u32).
        unsafe {
            if dict_size <= u8::MAX as u32 {
                self.write_u8(idx, code as u8);
            } else if dict_size <= u16::MAX as u32 {
                self.write_u16(idx, code as u16);
            } else {
                self.write_u32(idx, code);
            }
        }
    }

    /// Returns a mutable bulk slice over the vector's flat data buffer for
    /// `len` elements of type `T` (`P7`).
    ///
    /// # Safety
    ///
    /// - The vector must be a flat, writable vector whose physical element
    ///   layout matches `T` (e.g., `i32` for `INTEGER`, `i64` for `BIGINT`,
    ///   `f64` for `DOUBLE`) and is aligned to `align_of::<T>()`.
    /// - Do **not** use `i128` or `u128` (`HUGEINT` / `UHUGEINT` / `UUID`):
    ///   `DuckDB` stores 128-bit integers as 8-byte-aligned `{ lower: u64, upper: i64/u64 }`
    ///   (which can violate `align_of::<i128>() == 16` and swaps halves on
    ///   big-endian targets); use [`write_i128`][Self::write_i128] /
    ///   [`write_u128`][Self::write_u128] instead.
    /// - Every slot, including NULL rows, must already contain an initialized,
    ///   valid `T` before forming the slice. `Copy` and matching layout alone
    ///   are insufficient. Initialize fresh output with individual writes.
    /// - The slice must fit within one allocation and `isize::MAX` bytes.
    ///   Do not access the buffer through other handles or reallocate it
    ///   while the slice lives. Mutating data does not update validity.
    /// - `len` must not exceed the vector's capacity.
    #[inline]
    pub unsafe fn as_mut_slice<T: Copy>(&mut self, len: usize) -> &mut [T] {
        if len == 0 || self.data.is_null() {
            return &mut [];
        }
        let ptr = self.data.cast::<T>();
        debug_assert!(
            ptr.is_aligned(),
            "VectorWriter::as_mut_slice: vector data buffer is not aligned for T"
        );
        // SAFETY: `ptr` is non-null, aligned, writable for `len` elements of `T`
        // per caller's contract, and exclusively borrowed via `&mut self`.
        unsafe { core::slice::from_raw_parts_mut(ptr, len) }
    }

    /// Ensures the validity bitmap is writable and returns it as a mutable
    /// slice of 64-bit words covering `row_count` rows (`P7`).
    ///
    /// Returns `None` if the vector has no validity mask (e.g., a non-flat
    /// vector). Note: mutating validity words directly does **not** propagate
    /// NULLs into `STRUCT`/`ARRAY` children; use [`set_null`][Self::set_null]
    /// or [`set_null_range`][Self::set_null_range] for nested vectors.
    ///
    /// # Safety
    ///
    /// `row_count` must not exceed the vector's capacity.
    pub unsafe fn validity_words_mut(&mut self, row_count: usize) -> Option<&mut [u64]> {
        // SAFETY: `self.vector` is valid per constructor's contract.
        let (validity, _) = unsafe { self.resolve_null_state() };
        if validity.is_null() {
            return None;
        }
        let words = row_count.div_ceil(64);
        if words == 0 {
            return Some(&mut []);
        }
        // SAFETY: `validity` is non-null and writable for at least `words` u64 entries.
        Some(unsafe { core::slice::from_raw_parts_mut(validity, words) })
    }

    /// Writes a `UUID` value at row `idx`.
    ///
    /// Writes `bits` — the UUID's **textual** 128 bits, as every Rust `Uuid`
    /// type holds them — at row `idx`.
    ///
    /// A `UUID` column is physically a `HUGEINT`, but `DuckDB` stores it with
    /// the top bit flipped so that signed integer ordering matches UUID string
    /// ordering. This applies that flip, so the value you pass is the value the
    /// column renders. Use [`write_i128`][Self::write_i128] to write the raw
    /// storage instead, and [`uuid_to_storage`][crate::vector::uuid_to_storage]
    /// to convert between the two.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `UUID` type.
    #[inline]
    pub const unsafe fn write_uuid(&mut self, idx: usize, bits: u128) {
        // SAFETY: UUID is stored as HUGEINT, with DuckDB's top-bit flip applied.
        unsafe { self.write_i128(idx, crate::vector::uuid::uuid_to_storage(bits)) };
    }

    /// Writes a VARCHAR string value at row `idx`.
    ///
    /// This is an alias for [`write_varchar`][VectorWriter::write_varchar] provided
    /// for discoverability — extension authors often look for `write_str` first.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `VARCHAR` type.
    #[inline]
    pub unsafe fn write_str(&mut self, idx: usize, value: &str) {
        // SAFETY: Delegates to write_varchar; same contract.
        unsafe { self.write_varchar(idx, value) };
    }

    /// Writes a `u128` (UHUGEINT) value at row `idx`.
    ///
    /// `DuckDB` stores UHUGEINT as `{ lower: u64, upper: u64 }`, `lower` first,
    /// each in the target's byte order: 16 bytes per value.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `UHUGEINT` type.
    #[inline]
    pub const unsafe fn write_u128(&mut self, idx: usize, value: u128) {
        // SAFETY: UHUGEINT = { lower: u64, upper: u64 } = 16 bytes.
        let base = unsafe { self.data.add(idx * 16) };
        #[allow(
            clippy::cast_possible_truncation,
            reason = "splitting u128 into DuckDB's low u64 and high u64 halves"
        )]
        let lower = value as u64;
        #[allow(
            clippy::cast_possible_truncation,
            reason = "upper 64 bits of u128 fit exactly into u64"
        )]
        let upper = (value >> 64) as u64;
        // SAFETY: `base` and `base + 8` are the `lower`/`upper` halves of row
        // `idx`'s 16-byte `duckdb_uhugeint` ({uint64_t lower; uint64_t upper},
        // duckdb.h) in `self.data`, the flat data buffer the constructor's contract
        // keeps valid. Both 8-byte writes stay in bounds because `idx` is within
        // the vector's capacity (`# Safety` clause 1) and a UHUGEINT vector (clause
        // 2) stores 16 bytes per row; `write_unaligned` needs no alignment.
        unsafe {
            core::ptr::write_unaligned(base.cast::<u64>(), lower);
            core::ptr::write_unaligned(base.add(8).cast::<u64>(), upper);
        }
    }

    /// Writes a `TIMESTAMP WITH TIME ZONE` value at row `idx`, as microseconds
    /// since the Unix epoch in UTC.
    ///
    /// `TIMESTAMPTZ` shares `TIMESTAMP`'s 8-byte `i64` storage; only the logical
    /// type differs.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIMESTAMPTZ` type.
    #[inline]
    pub const unsafe fn write_timestamp_tz(&mut self, idx: usize, micros_since_epoch: i64) {
        // SAFETY: TIMESTAMPTZ is stored as i64 microseconds.
        unsafe { self.write_i64(idx, micros_since_epoch) };
    }

    /// Writes a `TIMESTAMP_S` value at row `idx`, as seconds since the epoch.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIMESTAMP_S` type.
    #[inline]
    pub const unsafe fn write_timestamp_s(&mut self, idx: usize, seconds_since_epoch: i64) {
        // SAFETY: TIMESTAMP_S is stored as i64 seconds.
        unsafe { self.write_i64(idx, seconds_since_epoch) };
    }

    /// Writes a `TIMESTAMP_MS` value at row `idx`, as milliseconds since the
    /// epoch.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIMESTAMP_MS` type.
    #[inline]
    pub const unsafe fn write_timestamp_ms(&mut self, idx: usize, millis_since_epoch: i64) {
        // SAFETY: TIMESTAMP_MS is stored as i64 milliseconds.
        unsafe { self.write_i64(idx, millis_since_epoch) };
    }

    /// Writes a `TIMESTAMP_NS` value at row `idx`, as nanoseconds since the
    /// epoch.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIMESTAMP_NS` type.
    #[inline]
    pub const unsafe fn write_timestamp_ns(&mut self, idx: usize, nanos_since_epoch: i64) {
        // SAFETY: TIMESTAMP_NS is stored as i64 nanoseconds.
        unsafe { self.write_i64(idx, nanos_since_epoch) };
    }

    /// Writes a `TIMESTAMPTZ_NS` value at row `idx`, as nanoseconds since the
    /// epoch (`DuckDB` 2.0.0+).
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIMESTAMPTZ_NS` type.
    #[inline]
    pub const unsafe fn write_timestamp_tz_ns(&mut self, idx: usize, nanos_since_epoch: i64) {
        // SAFETY: TIMESTAMPTZ_NS is stored as i64 nanoseconds
        // (`timestamp_tz_ns_t` wraps a `timestamp_ns_t`).
        unsafe { self.write_i64(idx, nanos_since_epoch) };
    }

    /// Writes a `TIME WITH TIME ZONE` value at row `idx`.
    ///
    /// `bits` is `DuckDB`'s packed representation; build one with
    /// [`datetime::time_tz_bits`][crate::datetime::time_tz_bits] rather than
    /// assembling it by hand. `DuckDB` does not check it: an encoding with a
    /// time past `24:00:00` or an offset past `±15:59:59` renders as garbage
    /// (`u64::MAX` as `b}:25:11.627775-4644:20:16`).
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `TIMETZ` type.
    #[inline]
    pub const unsafe fn write_time_tz(&mut self, idx: usize, bits: u64) {
        // SAFETY: TIMETZ is stored as a 64-bit packed value.
        unsafe { self.write_u64(idx, bits) };
    }

    /// Writes a `DECIMAL` value at row `idx` from its unscaled representation.
    ///
    /// `DuckDB` stores a `DECIMAL` in the narrowest integer that fits its
    /// declared width — `i16` up to 4 digits, `i32` up to 9, `i64` up to 18, and
    /// `i128` beyond — so the width must match the column's type. Get it from
    /// [`LogicalType::decimal_width`][crate::types::LogicalType::decimal_width].
    ///
    /// # The value is not checked
    ///
    /// `unscaled` is narrowed to the physical integer with `as`, so a value
    /// the width cannot hold is stored wrong without any error: `70000` in a
    /// `DECIMAL(4, 0)` is stored as `4464`, and `10000`, which fits an `i16`, is
    /// stored as it is, one digit wider than the type allows. `DuckDB` does not
    /// validate either on read. Use [`decimal`][Self::decimal], which reads the
    /// width from the vector's type and checks each value against it, for a
    /// value computed from other data (a sum, a product, a conversion),
    /// and this method only for a value already known to satisfy
    /// `|unscaled| < 10^width`, such as one read back from a column of the same
    /// width.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    /// - The vector must have `DECIMAL` type with exactly this `width`. The
    ///   width also picks how many bytes are written: a `width` above the
    ///   column's writes a wider integer than its storage holds, past the end of
    ///   the vector's buffer for the last rows.
    /// - `|unscaled|` must be below `10^width`. Breaking this is not memory
    ///   unsafe, but it silently corrupts the result.
    #[inline]
    pub const unsafe fn write_decimal(&mut self, idx: usize, width: u8, unscaled: i128) {
        // SAFETY: the caller guarantees `width` matches the column's declared
        // width, which fixes the physical storage type.
        unsafe {
            #[allow(
                clippy::cast_possible_truncation,
                reason = "caller guarantees |unscaled| < 10^width fits DuckDB's physical integer width; use DecimalWriter for checked writes"
            )]
            if width <= 4 {
                self.write_i16(idx, unscaled as i16);
            } else if width <= 9 {
                self.write_i32(idx, unscaled as i32);
            } else if width <= 18 {
                self.write_i64(idx, unscaled as i64);
            } else {
                self.write_i128(idx, unscaled);
            }
        }
    }

    /// Marks row `idx` as NULL in the output vector.
    ///
    /// For a `STRUCT` vector this also marks row `idx` NULL in every field,
    /// recursively; for an `ARRAY` vector of size `n`, child rows
    /// `idx * n .. idx * n + n`. See the
    /// [module docs](crate::vector::writer#nulls-in-nested-vectors).
    /// [`set_valid`][Self::set_valid] undoes all of it.
    ///
    /// # Pitfall L4: `ensure_validity_writable`
    ///
    /// This method calls `duckdb_vector_ensure_validity_writable` before
    /// `duckdb_vector_get_validity`, which is required before writing any NULL
    /// flags. Without it, a vector that has no mask yet yields a NULL mask
    /// pointer and the NULL is silently dropped.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    pub unsafe fn set_null(&mut self, idx: usize) {
        // SAFETY: self.vector is valid per constructor's contract.
        let (validity, children) = unsafe { self.resolve_null_state() };
        debug_assert!(
            !validity.is_null(),
            "set_null on a vector with no validity mask"
        );
        if validity.is_null() {
            return;
        }
        // SAFETY: validity is now initialized and idx is in bounds per caller's
        // contract, so word `idx / 64` lies inside the mask.
        unsafe { *validity.add(idx >> 6) &= !(1_u64 << (idx & 63)) };
        for target in children {
            // SAFETY: `idx` is in bounds per caller's contract.
            unsafe { target.clear(idx..idx + 1) };
        }
    }

    /// Marks every row in `range` as NULL using word-level bitmap operations
    /// (`P6`).
    ///
    /// Equivalent to calling [`set_null`][Self::set_null] for each index, but
    /// resolves the validity bitmap once and clears 64 rows per word.
    ///
    /// # Safety
    ///
    /// Every index in `range` must be within the vector's capacity.
    pub unsafe fn set_null_range(&mut self, range: core::ops::Range<usize>) {
        if range.is_empty() {
            return;
        }
        // SAFETY: self.vector is valid per constructor's contract.
        let (validity, children) = unsafe { self.resolve_null_state() };
        if validity.is_null() {
            return;
        }
        // SAFETY: `validity` is writable and `range` is within capacity.
        unsafe { bitmap_clear_range(validity, range.start, range.end) };
        for target in children {
            // SAFETY: `range` is within capacity per caller's contract.
            unsafe { target.clear(range.clone()) };
        }
    }

    /// Applies a 64-row validity bitmask word (`0` bits become NULL; `1` bits
    /// remain untouched) at `word_idx`, used by [`crate::data_chunk::DataChunk::propagate_nulls`]
    /// (`P3`).
    ///
    /// # Safety
    ///
    /// `word_idx` must be within the vector's validity mask and every `0` bit
    /// in `valid_mask` must correspond to a row within the vector's capacity.
    pub(crate) unsafe fn propagate_null_word(&mut self, word_idx: usize, valid_mask: u64) {
        if valid_mask == u64::MAX {
            return;
        }
        // SAFETY: `self.vector` is valid per constructor's contract.
        let (validity, children) = unsafe { self.resolve_null_state() };
        if validity.is_null() {
            return;
        }
        // SAFETY: `word_idx` is in bounds per caller's contract.
        unsafe { *validity.add(word_idx) &= valid_mask };
        if !children.is_empty() {
            let mut null_bits = !valid_mask;
            let base = word_idx * 64;
            while null_bits != 0 {
                let bit = null_bits.trailing_zeros() as usize;
                let row = base + bit;
                for target in children {
                    // SAFETY: every cleared bit lies within capacity per contract.
                    unsafe { target.clear(row..row + 1) };
                }
                null_bits &= null_bits - 1;
            }
        }
    }

    /// Resolves (once) the writable validity bitmap pointer and any nested
    /// child targets.
    ///
    /// For primitive / flat / `LIST` / `MAP` vectors, stores the `*mut u64`
    /// pointer directly in `self.nulls` with zero heap allocation (`P6`). Only
    /// `STRUCT` and `ARRAY` vectors with descendant masks allocate a
    /// `Box<NestedNullState>`.
    ///
    /// # Safety
    ///
    /// `self.vector` must still be a valid, flat, writable vector.
    #[inline]
    unsafe fn resolve_null_state(&mut self) -> (*mut u64, &[NullTarget]) {
        if !self.nulls.is_null() {
            if (self.nulls.addr() & NESTED_TAG) == 0 {
                #[allow(
                    clippy::cast_ptr_alignment,
                    reason = "untagged self.nulls was stored directly from DuckDB's aligned *mut u64 validity pointer"
                )]
                return (self.nulls.cast::<u64>(), &[]);
            }
            #[allow(
                clippy::cast_ptr_alignment,
                reason = "tagged self.nulls was created from Box::into_raw(Box<NestedNullState>) with NestedNullState alignment"
            )]
            let ptr = self
                .nulls
                .map_addr(|a| a & !NESTED_TAG)
                .cast::<NestedNullState>();
            // SAFETY: tagged pointer was created from `Box::into_raw` in this
            // method and stays alive until `self` is dropped.
            let state = unsafe { &*ptr };
            return (state.validity, &state.children);
        }
        // SAFETY: cold path initializes once per writer.
        unsafe { self.resolve_null_state_cold() }
    }

    #[cold]
    #[inline(never)]
    unsafe fn resolve_null_state_cold(&mut self) -> (*mut u64, &[NullTarget]) {
        let vector = self.vector;
        if vector.is_null() {
            return (core::ptr::null_mut(), &[]);
        }
        // SAFETY: `vector` is valid per constructor's contract.
        unsafe { duckdb_vector_ensure_validity_writable(vector) };
        // SAFETY: the mask was just allocated, so the pointer is usable.
        let validity = unsafe { duckdb_vector_get_validity(vector) };
        if validity.is_null() {
            return (core::ptr::null_mut(), &[]);
        }
        // SAFETY: `vector` is valid, flat, and writable.
        let targets = unsafe { nested_null::resolve(vector) };
        if targets.is_empty() && (validity.addr() & NESTED_TAG) == 0 {
            self.nulls = validity.cast::<u8>();
            (validity, &[])
        } else {
            let boxed = Box::new(NestedNullState {
                validity,
                children: targets.into_boxed_slice(),
            });
            let raw_typed = Box::into_raw(boxed);
            self.nulls = raw_typed.cast::<u8>().map_addr(|a| a | NESTED_TAG);
            // SAFETY: `raw_typed` points to the just-allocated `NestedNullState`.
            let state = unsafe { &*raw_typed };
            (state.validity, &state.children)
        }
    }

    /// Marks row `idx` as valid (non-NULL) in the output vector.
    ///
    /// Use this to undo a previous [`set_null`][Self::set_null] call for a row,
    /// or to explicitly mark a row as valid after writing its value.
    ///
    /// If the row is NULL, this also marks valid everything
    /// [`set_null`][Self::set_null] marked NULL below it — every field of a
    /// `STRUCT` row and every element of an `ARRAY` row, recursively — so
    /// that values written there afterwards are read. Write any field or
    /// element NULLs *after* this call. If the row is already valid, nothing
    /// below it is touched, so marking a row valid after writing its fields
    /// keeps any field NULLs.
    ///
    /// Like [`set_null`][Self::set_null], this calls `ensure_validity_writable`
    /// before modifying the validity bitmap.
    ///
    /// # Safety
    ///
    /// - `idx` must be within the vector's capacity.
    pub unsafe fn set_valid(&mut self, idx: usize) {
        // SAFETY: self.vector is valid per constructor's contract.
        let (validity, children) = unsafe { self.resolve_null_state() };
        if validity.is_null() {
            return;
        }
        let bit_mask = 1_u64 << (idx & 63);
        // SAFETY: validity is initialized and idx is in bounds per caller's contract.
        let word = unsafe { &mut *validity.add(idx >> 6) };
        let was_null = (*word & bit_mask) == 0;
        *word |= bit_mask;
        if was_null {
            for target in children {
                // SAFETY: `idx` is in bounds per caller's contract.
                unsafe { target.restore(idx..idx + 1) };
            }
        }
    }

    /// Returns the underlying raw vector handle.
    #[must_use]
    #[inline]
    pub const fn as_raw(&self) -> duckdb_vector {
        self.vector
    }

    /// A writer attached to no vector, for layout tests that never write.
    #[cfg(test)]
    pub(crate) const fn detached() -> Self {
        Self {
            vector: core::ptr::null_mut(),
            data: core::ptr::null_mut(),
            nulls: core::ptr::null_mut(),
        }
    }
}

/// Mirrors `Bignum::Verify` and `Bignum::SetHeader` in `DuckDB`'s `bignum.cpp`.
const fn canonical_bignum(bytes: &[u8]) -> bool {
    let [hi, mid, lo, first, ..] = *bytes else {
        return false;
    };
    let negative = hi & 0x80 == 0;
    let mask = if negative { 0xff } else { 0 };
    let count = u32::from_be_bytes([0, (hi ^ mask) & 0x7f, mid ^ mask, lo ^ mask]);
    count as usize == bytes.len() - 3 && (first != mask || (!negative && count == 1))
}

/// `DuckDB`'s `Bit::Finalize` sets the unused leading bits to one.
fn canonical_bit(bytes: &[u8]) -> bool {
    matches!(bytes, [padding, first, ..] if *padding <= 7 && first.leading_ones() >= u32::from(*padding))
}

#[cfg(test)]
mod tests {
    // Functional tests for VectorWriter require a live DuckDB instance and are
    // located in tests/integration_test.rs. Unit tests here verify the struct
    // layout and any pure-Rust logic.

    #[test]
    fn bignum_header_and_magnitude_agree() {
        use super::canonical_bignum;
        for bad in [
            &[][..],
            &[0x80, 0, 1],
            &[0x80, 0, 0, 1],
            &[0x80, 0, 2, 1],
            &[0x80, 0, 1, 1, 0],
            &[0x80, 0, 2, 0, 1],
            &[0x7f, 0xff, 0xfe, 0xff],
            &[0x7f, 0xff, 0xfd, 0xff, 1],
            &[0x81, 0, 1, 1],
            &[0x80, 1, 1, 1],
        ] {
            assert!(!canonical_bignum(bad), "{bad:?}");
        }
        assert!(canonical_bignum(&[0x80, 0, 1, 0]));
        for count in [1_u32, 2, 255, 256, 65_536] {
            let mut bytes = (count | 0x80_0000).to_be_bytes()[1..].to_vec();
            bytes.resize(3 + count as usize, 1);
            assert!(canonical_bignum(&bytes));
            for b in &mut bytes {
                *b = !*b;
            }
            assert!(canonical_bignum(&bytes));
        }
    }

    #[test]
    fn canonical_bit_requires_data_and_one_filled_padding() {
        for bad in [&[][..], &[0], &[7], &[8, 255], &[255, 255], &[5, 7]] {
            assert!(!super::canonical_bit(bad));
        }
        for padding in 0..=7 {
            let mask = !(u8::MAX >> padding);
            assert!(super::canonical_bit(&[padding, mask, 0]));
            assert!(super::canonical_bit(&[padding, 0xff]));
            if padding != 0 {
                assert!(!super::canonical_bit(&[padding, mask & 0x7f]));
            }
        }
    }

    #[test]
    fn size_of_vector_writer() {
        use super::VectorWriter;
        use std::mem::size_of;
        // vector + data + the boxed, lazily-resolved NULL state (validity
        // pointer and nested masks).
        assert_eq!(size_of::<VectorWriter>(), 3 * size_of::<usize>());
    }
}
