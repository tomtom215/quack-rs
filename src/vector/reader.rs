// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Safe typed reading from `DuckDB` data vectors.
//!
//! [`VectorReader`] provides safe access to the typed data in a `DuckDB` vector
//! without requiring direct raw pointer manipulation.
//!
//! # Pitfalls solved
//!
//! - **L5**: Booleans are read as `u8 != 0`, never as `bool`, because `DuckDB`'s
//!   C API does not guarantee the Rust `bool` invariant (must be 0 or 1).
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::vector::VectorReader;
//! use libduckdb_sys::{duckdb_data_chunk, duckdb_data_chunk_get_vector,
//!                     duckdb_data_chunk_get_size};
//!
//! // Inside a DuckDB aggregate `update` callback:
//! // let reader = unsafe { VectorReader::new(chunk, 0) };
//! // for row in 0..reader.row_count() {
//! //     if reader.is_valid(row) {
//! //         let val = unsafe { reader.read_i64(row) };
//! //     }
//! // }
//! ```

use libduckdb_sys::{
    duckdb_data_chunk, duckdb_data_chunk_get_size, duckdb_data_chunk_get_vector, duckdb_vector,
    duckdb_vector_get_data, duckdb_vector_get_validity, idx_t,
};

/// A typed reader for a single column in a `DuckDB` data chunk.
///
/// `VectorReader` wraps a pointer to a `DuckDB` vector's data buffer and
/// provides ergonomic, type-checked access methods for common `DuckDB` types.
///
/// # Lifetimes
///
/// The reader borrows from the data chunk. Do not call `duckdb_destroy_data_chunk`
/// while a `VectorReader` that references it is live.
#[derive(Debug)]
pub struct VectorReader {
    vector: duckdb_vector,
    data: *const u8,
    validity: *mut u64,
    row_count: usize,
}

impl VectorReader {
    /// Creates a new `VectorReader` for the given column in a data chunk.
    ///
    /// # Safety
    ///
    /// - `chunk` must be a valid `duckdb_data_chunk` for the duration of this reader's lifetime.
    /// - `col_idx` must be a valid column index in the chunk. Its vector must
    ///   remain flat for the reader's lifetime. A dictionary data accessor can throw.
    pub unsafe fn new(chunk: duckdb_data_chunk, col_idx: usize) -> Self {
        // SAFETY: Caller guarantees chunk is valid.
        let row_count = usize::try_from(unsafe { duckdb_data_chunk_get_size(chunk) }).unwrap_or(0);
        // SAFETY: col_idx is valid per caller's contract.
        let vector = unsafe { duckdb_data_chunk_get_vector(chunk, col_idx as idx_t) };
        // SAFETY: vector is non-null for valid column indices.
        let data = unsafe { duckdb_vector_get_data(vector) }.cast::<u8>();
        // SAFETY: may be null if all values are valid (no NULLs); checked in is_valid.
        let validity = unsafe { duckdb_vector_get_validity(vector) };
        Self {
            vector,
            data,
            validity,
            row_count,
        }
    }

    /// Creates a `VectorReader` directly from a raw `duckdb_vector` handle.
    ///
    /// Use this when you already have a child vector (e.g., from
    /// [`StructVector::get_child`][crate::vector::complex::StructVector::get_child] or
    /// [`ListVector::get_child`][crate::vector::complex::ListVector::get_child]).
    ///
    /// # Safety
    ///
    /// - `vector` must be a valid, flat `duckdb_vector` for the duration of this reader's lifetime.
    /// - `row_count` must equal the number of valid rows in the vector.
    pub unsafe fn from_vector(vector: duckdb_vector, row_count: usize) -> Self {
        // SAFETY: vector is valid per caller's contract.
        let data = unsafe { duckdb_vector_get_data(vector) }.cast::<u8>();
        // SAFETY: `duckdb_vector_get_validity` returns null for a null handle and
        // otherwise reads the vector's validity mask (data_chunk-c.cpp); `# Safety`
        // clause 1 makes `vector` valid. A null result (all-valid mask, or a
        // non-flat, non-constant vector) is handled by `is_valid`.
        let validity = unsafe { duckdb_vector_get_validity(vector) };
        Self {
            vector,
            data,
            validity,
            row_count,
        }
    }

    /// Returns the raw underlying `duckdb_vector` handle.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_vector {
        self.vector
    }

    /// Returns the number of rows in this vector.
    #[cfg_attr(test, mutants::skip)]
    #[must_use]
    #[inline]
    pub const fn row_count(&self) -> usize {
        self.row_count
    }

    /// Returns `true` if the value at row `idx` is not NULL.
    ///
    /// # Safety
    ///
    /// `idx` must be less than `self.row_count()`.
    #[inline]
    pub unsafe fn is_valid(&self, idx: usize) -> bool {
        if self.validity.is_null() {
            return true;
        }
        // The bit is tested here, not through `duckdb_validity_row_is_valid`: an
        // FFI call per row was about a third of a nullable `map1`'s cost, and
        // `duckdb.h` documents this layout (bit `idx % 64` of word `idx / 64`,
        // set when the row is valid) as the faster way to read it.
        // SAFETY: validity is non-null and idx is in bounds per caller's contract,
        // so word `idx / 64` lies inside the mask.
        unsafe { (*self.validity.add(idx >> 6) >> (idx & 63)) & 1 != 0 }
    }

    /// Reads an `i8` (TINYINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TINYINT` data.
    /// - The value at `idx` must not be NULL (check with [`is_valid`][Self::is_valid]).
    #[inline]
    pub const unsafe fn read_i8(&self, idx: usize) -> i8 {
        // SAFETY: data points to valid TINYINT array, idx is in bounds.
        unsafe { core::ptr::read_unaligned(self.data.add(idx).cast::<i8>()) }
    }

    /// Reads an `i16` (SMALLINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `SMALLINT` data.
    #[inline]
    pub const unsafe fn read_i16(&self, idx: usize) -> i16 {
        // SAFETY: 2-byte read from valid SMALLINT vector.
        unsafe { core::ptr::read_unaligned(self.data.add(idx * 2).cast::<i16>()) }
    }

    /// Reads an `i32` (INTEGER) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`read_i8`][Self::read_i8].
    #[inline]
    pub const unsafe fn read_i32(&self, idx: usize) -> i32 {
        // SAFETY: 4-byte read from valid INTEGER vector.
        unsafe { core::ptr::read_unaligned(self.data.add(idx * 4).cast::<i32>()) }
    }

    /// Reads an `i64` (BIGINT / TIMESTAMP) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`read_i8`][Self::read_i8].
    #[inline]
    pub const unsafe fn read_i64(&self, idx: usize) -> i64 {
        // SAFETY: 8-byte read from valid BIGINT/TIMESTAMP vector.
        unsafe { core::ptr::read_unaligned(self.data.add(idx * 8).cast::<i64>()) }
    }

    /// Reads a `u8` (UTINYINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`read_i8`][Self::read_i8].
    #[inline]
    pub const unsafe fn read_u8(&self, idx: usize) -> u8 {
        // SAFETY: 1-byte read from valid UTINYINT vector.
        unsafe { *self.data.add(idx) }
    }

    /// Reads a `u16` (USMALLINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`read_i8`][Self::read_i8].
    #[inline]
    pub const unsafe fn read_u16(&self, idx: usize) -> u16 {
        // SAFETY: 2-byte read from valid USMALLINT vector.
        unsafe { core::ptr::read_unaligned(self.data.add(idx * 2).cast::<u16>()) }
    }

    /// Reads a `u32` (UINTEGER) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`read_i8`][Self::read_i8].
    #[inline]
    pub const unsafe fn read_u32(&self, idx: usize) -> u32 {
        // SAFETY: 4-byte read from valid UINTEGER vector.
        unsafe { core::ptr::read_unaligned(self.data.add(idx * 4).cast::<u32>()) }
    }

    /// Reads a `u64` (UBIGINT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`read_i8`][Self::read_i8].
    #[inline]
    pub const unsafe fn read_u64(&self, idx: usize) -> u64 {
        // SAFETY: 8-byte read from valid UBIGINT vector.
        unsafe { core::ptr::read_unaligned(self.data.add(idx * 8).cast::<u64>()) }
    }

    /// Reads an `f32` (FLOAT) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`read_i8`][Self::read_i8].
    #[inline]
    pub const unsafe fn read_f32(&self, idx: usize) -> f32 {
        // SAFETY: 4-byte read from valid FLOAT vector.
        unsafe { core::ptr::read_unaligned(self.data.add(idx * 4).cast::<f32>()) }
    }

    /// Reads an `f64` (DOUBLE) value at row `idx`.
    ///
    /// # Safety
    ///
    /// See [`read_i8`][Self::read_i8].
    #[inline]
    pub const unsafe fn read_f64(&self, idx: usize) -> f64 {
        // SAFETY: 8-byte read from valid DOUBLE vector.
        unsafe { core::ptr::read_unaligned(self.data.add(idx * 8).cast::<f64>()) }
    }

    /// Reads a `bool` (BOOLEAN) value at row `idx`.
    ///
    /// # Pitfall L5: Defensive boolean reading
    ///
    /// This method reads the underlying byte as `u8` and compares with `!= 0`,
    /// rather than casting directly to `bool`. `DuckDB`'s C API does not guarantee
    /// the Rust `bool` invariant (must be exactly 0 or 1), so a direct cast could
    /// cause undefined behaviour.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `BOOLEAN` data.
    #[inline]
    pub const unsafe fn read_bool(&self, idx: usize) -> bool {
        // SAFETY: BOOLEAN data is stored as 1 byte per value.
        // We read as u8 (not bool) to avoid UB if DuckDB sets non-0/1 values.
        // This is Pitfall L5: always read boolean as u8 then compare != 0.
        unsafe { *self.data.add(idx) != 0 }
    }

    /// Reads an `i128` (HUGEINT) value at row `idx`.
    ///
    /// `DuckDB` stores HUGEINT as `{ lower: u64, upper: i64 }`, `lower` first,
    /// each in the target's byte order: 16 bytes per value.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `HUGEINT` data.
    /// - The value at `idx` must not be NULL (check with [`is_valid`][Self::is_valid]).
    #[inline]
    pub const unsafe fn read_i128(&self, idx: usize) -> i128 {
        // SAFETY: HUGEINT is stored as { lower: u64, upper: i64 } = 16 bytes.
        // `lower` is at offset 0 and `upper` at offset 8, each a native-endian integer.
        let base = unsafe { self.data.add(idx * 16) };
        // SAFETY: `base` is row `idx`'s 16-byte `duckdb_hugeint` ({lower: u64,
        // upper: i64}, duckdb.h) in the vector's data buffer, in bounds because
        // `idx < self.row_count()` (`# Safety` clause 1) and a HUGEINT column
        // (clause 2) stores 16 bytes per row; `read_unaligned` needs no alignment.
        let lower = unsafe { core::ptr::read_unaligned(base.cast::<u64>()) };
        // SAFETY: `base + 8 .. base + 16` is the `upper` half of the same in-bounds
        // 16-byte value; `read_unaligned` needs no alignment.
        let upper = unsafe { core::ptr::read_unaligned(base.add(8).cast::<i64>()) };
        // Widening casts: u64→i128 and i64→i128 are always lossless.
        #[allow(
            clippy::cast_lossless,
            reason = "const fn cannot use i128::from; widening i64/u64 to i128 is lossless"
        )]
        let result = (upper as i128) << 64 | (lower as i128);
        result
    }

    /// Reads a `u128` (UHUGEINT) value at row `idx`.
    ///
    /// `DuckDB` stores UHUGEINT as `{ lower: u64, upper: u64 }`, `lower` first,
    /// each in the target's byte order: 16 bytes per value.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `UHUGEINT` data.
    #[inline]
    pub const unsafe fn read_u128(&self, idx: usize) -> u128 {
        // SAFETY: UHUGEINT = { lower: u64, upper: u64 } = 16 bytes.
        let base = unsafe { self.data.add(idx * 16) };
        // SAFETY: `base` is row `idx`'s 16-byte `duckdb_uhugeint` ({lower: u64,
        // upper: u64}, duckdb.h) in the vector's data buffer, in bounds because
        // `idx < self.row_count()` (`# Safety` clause 1) and a UHUGEINT column
        // (clause 2) stores 16 bytes per row; `read_unaligned` needs no alignment.
        let lower = unsafe { core::ptr::read_unaligned(base.cast::<u64>()) };
        // SAFETY: `base + 8 .. base + 16` is the `upper` half of the same in-bounds
        // 16-byte value; `read_unaligned` needs no alignment.
        let upper = unsafe { core::ptr::read_unaligned(base.add(8).cast::<u64>()) };
        ((upper as u128) << 64) | (lower as u128)
    }

    /// Reads a `TIMESTAMP WITH TIME ZONE` value at row `idx`, as microseconds
    /// since the Unix epoch in UTC.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIMESTAMPTZ` data.
    #[inline]
    pub const unsafe fn read_timestamp_tz(&self, idx: usize) -> i64 {
        // SAFETY: TIMESTAMPTZ shares TIMESTAMP's i64 storage.
        unsafe { self.read_i64(idx) }
    }

    /// Reads a `TIMESTAMP_S` value at row `idx`, as seconds since the epoch.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIMESTAMP_S` data.
    #[inline]
    pub const unsafe fn read_timestamp_s(&self, idx: usize) -> i64 {
        // SAFETY: TIMESTAMP_S is stored as i64 seconds.
        unsafe { self.read_i64(idx) }
    }

    /// Reads a `TIMESTAMP_MS` value at row `idx`, as milliseconds since the
    /// epoch.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIMESTAMP_MS` data.
    #[inline]
    pub const unsafe fn read_timestamp_ms(&self, idx: usize) -> i64 {
        // SAFETY: TIMESTAMP_MS is stored as i64 milliseconds.
        unsafe { self.read_i64(idx) }
    }

    /// Reads a `TIMESTAMP_NS` value at row `idx`, as nanoseconds since the
    /// epoch.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIMESTAMP_NS` data.
    #[inline]
    pub const unsafe fn read_timestamp_ns(&self, idx: usize) -> i64 {
        // SAFETY: TIMESTAMP_NS is stored as i64 nanoseconds.
        unsafe { self.read_i64(idx) }
    }

    /// Reads a `TIMESTAMPTZ_NS` value at row `idx`, as nanoseconds since the
    /// epoch (`DuckDB` 2.0.0+).
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIMESTAMPTZ_NS` data.
    #[inline]
    pub const unsafe fn read_timestamp_tz_ns(&self, idx: usize) -> i64 {
        // SAFETY: TIMESTAMPTZ_NS is stored as i64 nanoseconds
        // (`timestamp_tz_ns_t` wraps a `timestamp_ns_t`).
        unsafe { self.read_i64(idx) }
    }

    /// Reads a `TIME WITH TIME ZONE` value at row `idx` as `DuckDB`'s packed
    /// 64-bit representation.
    ///
    /// Decode it with
    /// [`datetime::time_tz_from_bits`][crate::datetime::time_tz_from_bits].
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIMETZ` data.
    #[inline]
    pub const unsafe fn read_time_tz(&self, idx: usize) -> u64 {
        // SAFETY: TIMETZ is stored as a 64-bit packed value.
        unsafe { self.read_u64(idx) }
    }

    /// Reads a `DECIMAL` value at row `idx` as its unscaled integer.
    ///
    /// `DuckDB` stores a `DECIMAL` in the narrowest integer that fits its
    /// declared width — `i16` up to 4 digits, `i32` up to 9, `i64` up to 18, and
    /// `i128` up to 38 — so `width` must be the column's declared width. Get it
    /// from [`LogicalType::decimal_width`][crate::types::LogicalType::decimal_width].
    ///
    /// The represented number is `result / 10^scale`.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `DECIMAL` data with exactly this `width`.
    #[inline]
    pub const unsafe fn read_decimal(&self, idx: usize, width: u8) -> i128 {
        // SAFETY: the caller guarantees `width` matches the column's declared
        // width, which fixes the physical storage type.
        unsafe {
            if width <= 4 {
                self.read_i16(idx) as i128
            } else if width <= 9 {
                self.read_i32(idx) as i128
            } else if width <= 18 {
                self.read_i64(idx) as i128
            } else {
                self.read_i128(idx)
            }
        }
    }

    /// Returns `true` if `idx` addresses a row of this vector.
    ///
    /// Every `read_*` method requires `idx < row_count()`; this is the check to
    /// pair with them when the index comes from somewhere other than a
    /// `0..row_count()` loop.
    #[must_use]
    #[inline]
    pub const fn contains(&self, idx: usize) -> bool {
        idx < self.row_count
    }

    /// Reads a VARCHAR value at row `idx`.
    ///
    /// Returns an empty string if the data is not valid UTF-8 or if the internal
    /// string pointer is null.
    ///
    /// # Pitfall P7
    ///
    /// `DuckDB` stores strings in a 16-byte `duckdb_string_t` with two formats
    /// (inline for ≤ 12 bytes, pointer otherwise). This method handles both.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `VARCHAR` data.
    /// - Row `idx` must not be NULL (check [`is_valid`][Self::is_valid] first).
    ///   `DuckDB` does not reset the payload of a NULL row, so it can still
    ///   hold the pointer-format entry of a string from an earlier chunk,
    ///   whose memory may since have been freed or reused.
    /// - For pointer-format strings, the pointed-to heap memory must be valid
    ///   for the lifetime of the returned `&str`.
    pub unsafe fn read_str(&self, idx: usize) -> &str {
        // SAFETY: Caller guarantees data is a VARCHAR vector and idx is in bounds.
        unsafe { crate::vector::string::read_duck_string(self.data, idx) }
    }

    /// Reads a `VARCHAR` value at row `idx`, returning `Err(Utf8Error)` instead
    /// of silently returning `""` if the stored bytes are not valid UTF-8
    /// (`PREC-05`).
    ///
    /// # Errors
    ///
    /// Returns [`core::str::Utf8Error`] if the underlying byte slice is not
    /// valid UTF-8.
    ///
    /// # Safety
    ///
    /// Same preconditions as [`read_str`][Self::read_str].
    pub unsafe fn try_read_str(&self, idx: usize) -> Result<&str, core::str::Utf8Error> {
        // SAFETY: caller guarantees `self.data` is a VARCHAR/string vector,
        // `idx < self.row_count()`, and row `idx` is non-NULL.
        let bytes = unsafe { crate::vector::string::read_duck_blob(self.data, idx) };
        core::str::from_utf8(bytes)
    }

    /// Reads a `BLOB` (binary) value at row `idx`.
    ///
    /// `DuckDB` stores BLOBs using the same 16-byte `duckdb_string_t` layout as
    /// VARCHAR (inline for ≤12 bytes, pointer for larger values). The returned
    /// slice borrows from the vector's data buffer.
    ///
    /// The bytes are returned without UTF-8 validation.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `BLOB` data.
    /// - Row `idx` must not be NULL (check [`is_valid`][Self::is_valid] first).
    ///   `DuckDB` does not reset the payload of a NULL row, so it can still
    ///   hold the pointer-format entry of a string from an earlier chunk,
    ///   whose memory may since have been freed or reused.
    /// - The pointed-to memory must be valid for the lifetime of the returned slice.
    pub unsafe fn read_blob(&self, idx: usize) -> &[u8] {
        // SAFETY: BLOB uses the same duckdb_string_t layout as VARCHAR, so
        // `self.data` is a valid buffer for `read_duck_blob` and `idx` is in
        // bounds (clauses 1-2); clause 3 keeps both the vector's buffer and any
        // heap data alive for the returned slice, which is bound to `&self`.
        unsafe { crate::vector::string::read_duck_blob(self.data, idx) }
    }

    /// Reads a `UUID` value at row `idx` as a `u128`.
    ///
    /// Reads the UUID's **textual** 128 bits — the value the column renders,
    /// and what every Rust `Uuid` type holds.
    ///
    /// A `UUID` column is physically a `HUGEINT`, but `DuckDB` stores it with
    /// the top bit flipped so that signed integer ordering matches UUID string
    /// ordering, so the raw storage of
    /// `'11111111-2222-3333-4444-555555555555'` is `0x9111...`, not `0x1111...`.
    /// This undoes that. Use [`read_i128`][Self::read_i128] for the raw storage,
    /// and [`uuid_from_storage`][crate::vector::uuid_from_storage] to convert.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `UUID` data.
    #[inline]
    pub const unsafe fn read_uuid(&self, idx: usize) -> u128 {
        // SAFETY: UUID is stored as HUGEINT; undo DuckDB's top-bit flip.
        unsafe { crate::vector::uuid::uuid_from_storage(self.read_i128(idx)) }
    }

    /// Reads a `DATE` value at row `idx` as days since the Unix epoch.
    ///
    /// `DuckDB` stores DATE as a 4-byte `i32` representing the number of days
    /// since 1970-01-01. This is a semantic alias for [`read_i32`][Self::read_i32].
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `DATE` data.
    #[inline]
    pub const unsafe fn read_date(&self, idx: usize) -> i32 {
        // SAFETY: DATE is stored as i32 (days since epoch).
        unsafe { self.read_i32(idx) }
    }

    /// Reads a `TIMESTAMP` value at row `idx` as microseconds since the Unix epoch.
    ///
    /// `DuckDB` stores TIMESTAMP as an 8-byte `i64` representing microseconds
    /// since 1970-01-01 00:00:00 UTC. This is a semantic alias for
    /// [`read_i64`][Self::read_i64].
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIMESTAMP` data.
    #[inline]
    pub const unsafe fn read_timestamp(&self, idx: usize) -> i64 {
        // SAFETY: TIMESTAMP is stored as i64 (microseconds since epoch).
        unsafe { self.read_i64(idx) }
    }

    /// Reads a `TIME` value at row `idx` as microseconds since midnight.
    ///
    /// `DuckDB` stores TIME as an 8-byte `i64` representing microseconds since
    /// midnight. This is a semantic alias for [`read_i64`][Self::read_i64].
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIME` data.
    #[inline]
    pub const unsafe fn read_time(&self, idx: usize) -> i64 {
        // SAFETY: TIME is stored as i64 (microseconds since midnight).
        unsafe { self.read_i64(idx) }
    }

    /// Reads a `TIME_NS` value at row `idx` as nanoseconds since midnight
    /// (`DuckDB` 1.5.0+).
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `TIME_NS` data.
    #[inline]
    pub const unsafe fn read_time_ns(&self, idx: usize) -> i64 {
        // SAFETY: TIME_NS is stored as i64 (nanoseconds since midnight).
        unsafe { self.read_i64(idx) }
    }

    /// Reads an `INTERVAL` value at row `idx`.
    ///
    /// Returns a [`DuckInterval`][crate::interval::DuckInterval] struct.
    ///
    /// # Pitfall P8
    ///
    /// The `INTERVAL` struct is 16 bytes: `{ months: i32, days: i32, micros: i64 }`.
    /// This method handles the layout correctly using [`read_interval_at`][crate::interval::read_interval_at].
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must contain `INTERVAL` data.
    #[inline]
    pub const unsafe fn read_interval(&self, idx: usize) -> crate::interval::DuckInterval {
        // SAFETY: data is a valid INTERVAL vector and idx is in bounds.
        unsafe { crate::interval::read_interval_at(self.data, idx) }
    }

    /// Reads a Well-Known Binary (`WKB`) payload from a `GEOMETRY` vector at
    /// row `idx` (`DuckDB` 1.5.3+).
    ///
    /// # Safety
    ///
    /// Same preconditions as [`read_blob`][Self::read_blob] for a `GEOMETRY`
    /// column.
    #[inline]
    pub unsafe fn read_wkb(&self, idx: usize) -> &[u8] {
        // SAFETY: GEOMETRY stores WKB bytes in `duckdb_string_t`.
        unsafe { self.read_blob(idx) }
    }

    /// Reads the raw `BIT` payload (leading padding byte `0..=7` followed by
    /// bit bytes) at row `idx`.
    ///
    /// # Safety
    ///
    /// Same preconditions as [`read_blob`][Self::read_blob] for a `BIT` column.
    #[inline]
    pub unsafe fn read_bit(&self, idx: usize) -> &[u8] {
        // SAFETY: BIT stores its payload in `duckdb_string_t`.
        unsafe { self.read_blob(idx) }
    }

    /// Reads the raw `BIGNUM` (`VARINT`) binary payload at row `idx`.
    ///
    /// # Safety
    ///
    /// Same preconditions as [`read_blob`][Self::read_blob] for a `BIGNUM`
    /// column.
    #[inline]
    pub unsafe fn read_bignum(&self, idx: usize) -> &[u8] {
        // SAFETY: BIGNUM stores its payload in `duckdb_string_t`.
        unsafe { self.read_blob(idx) }
    }

    /// Reads an `ENUM` dictionary index at row `idx`, selecting the physical
    /// integer width (`u8`, `u16`, or `u32`) from `dict_size` to match
    /// `DuckDB`'s `EnumType::GetPhysicalType`.
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must have `ENUM` type with dictionary size `dict_size`.
    #[inline]
    pub const unsafe fn read_enum(&self, idx: usize, dict_size: u32) -> u32 {
        // SAFETY: physical enum width follows DuckDB's thresholds.
        unsafe {
            if dict_size <= u8::MAX as u32 {
                self.read_u8(idx) as u32
            } else if dict_size <= u16::MAX as u32 {
                self.read_u16(idx) as u32
            } else {
                self.read_u32(idx)
            }
        }
    }

    /// Iterates over the active member tags in a flat UNION chunk.
    ///
    /// NULL rows yield `None`. The tag child is resolved once per iterator.
    /// Create a fresh iterator for each chunk.
    ///
    /// # Safety
    ///
    /// The vector must be a flat UNION with a flat UTINYINT tag child.
    /// Keep the chunk and its children live and unchanged until the iterator
    /// is dropped, including across calls that fetch or reset chunks.
    pub unsafe fn read_union_tags(&self) -> impl ExactSizeIterator<Item = Option<u8>> + '_ {
        // SAFETY: child zero of the caller's flat UNION holds its tags.
        let tags = unsafe { libduckdb_sys::duckdb_struct_vector_get_child(self.vector, 0) };
        // SAFETY: the child has one entry per parent row.
        let reader = unsafe { Self::from_vector(tags, self.row_count) };
        (0..self.row_count).map(move |i| {
            // SAFETY: the range covers only live rows in both flat vectors.
            unsafe { (self.is_valid(i) && reader.is_valid(i)).then(|| reader.read_u8(i)) }
        })
    }

    /// Reads the active member tag (`0..member_count`) of a `UNION` vector at
    /// row `idx` (child 0 of the underlying `STRUCT` vector).
    ///
    /// # Safety
    ///
    /// - `idx` must be less than `self.row_count()`.
    /// - The column must be a valid `UNION` vector (with non-null `as_raw()`).
    #[inline]
    pub unsafe fn read_union_tag(&self, idx: usize) -> u8 {
        // SAFETY: a UNION vector is physically a STRUCT whose child 0 is the UTINYINT tag.
        let tags = unsafe { libduckdb_sys::duckdb_struct_vector_get_child(self.vector, 0) };
        // SAFETY: `tags` is the UTINYINT child vector covering `self.row_count` rows.
        let tag_reader = unsafe { Self::from_vector(tags, self.row_count) };
        // SAFETY: `idx < self.row_count` per caller's contract.
        unsafe { tag_reader.read_u8(idx) }
    }

    /// Returns a bulk slice over the vector's flat data buffer for all
    /// `self.row_count()` rows as `T` (`P7`).
    ///
    /// # Safety
    ///
    /// - The column must be a flat vector whose physical element layout matches
    ///   `T` (e.g., `i32` for `INTEGER`, `i64` for `BIGINT`, `f64` for
    ///   `DOUBLE`) and is aligned to `align_of::<T>()`.
    /// - **Every slot `0..self.row_count()` — including NULL rows — must
    ///   contain initialized bytes representing a valid `T`.** `DuckDB` does
    ///   not guarantee that NULL data slots are initialized, and forming `&[T]`
    ///   over uninitialized memory is immediate Undefined Behavior in Rust even
    ///   for integer `T: Copy`. When [`all_valid`][Self::all_valid] is `false`
    ///   and NULL slots are not known to be initialized, use
    ///   [`as_slice_uninit`][Self::as_slice_uninit] and call `assume_init_read`
    ///   only on valid rows.
    /// - Reading `bool` via `as_slice::<bool>` is **unsound** (Pitfall L5:
    ///   `DuckDB` may store non-0/1 bytes); read `as_slice::<u8>` (or
    ///   `as_slice_uninit::<u8>`) instead.
    /// - Do **not** use `i128` or `u128` (`HUGEINT` / `UHUGEINT` / `UUID`):
    ///   `DuckDB` stores 128-bit integers as 8-byte-aligned `{ lower: u64, upper: i64/u64 }`
    ///   (which can violate `align_of::<i128>() == 16` and swaps halves on
    ///   big-endian targets); use [`read_i128`][Self::read_i128] /
    ///   [`read_u128`][Self::read_u128] instead.
    #[inline]
    pub unsafe fn as_slice<T: Copy>(&self) -> &[T] {
        if self.row_count == 0 || self.data.is_null() {
            return &[];
        }
        let ptr = self.data.cast::<T>();
        debug_assert!(
            ptr.is_aligned(),
            "VectorReader::as_slice: vector data buffer is not aligned for T"
        );
        // SAFETY: `ptr` is non-null, aligned, and readable for `self.row_count`
        // initialized elements of `T` per caller's contract.
        unsafe { core::slice::from_raw_parts(ptr, self.row_count) }
    }

    /// Returns a bulk slice over the vector's flat data buffer as
    /// [`core::mem::MaybeUninit<T>`] for all `self.row_count()` rows.
    ///
    /// Unlike [`as_slice`][Self::as_slice], this is sound even when the vector
    /// contains NULL rows whose underlying data slots `DuckDB` left
    /// uninitialized: check [`is_valid`][Self::is_valid] (or
    /// [`validity_words`][Self::validity_words]) before calling
    /// `slot.assume_init()`.
    ///
    /// # Safety
    ///
    /// - The column must be a flat vector whose physical element layout matches
    ///   `T` and is aligned to `align_of::<T>()`.
    /// - The underlying vector must remain valid for the lifetime of the
    ///   returned slice.
    /// - Do **not** use `i128` or `u128` (`HUGEINT` / `UHUGEINT` / `UUID`) for
    ///   the alignment and endianness reasons documented on
    ///   [`as_slice`][Self::as_slice].
    #[inline]
    pub unsafe fn as_slice_uninit<T: Copy>(&self) -> &[core::mem::MaybeUninit<T>] {
        if self.row_count == 0 || self.data.is_null() {
            return &[];
        }
        let ptr = self.data.cast::<core::mem::MaybeUninit<T>>();
        debug_assert!(
            ptr.is_aligned(),
            "VectorReader::as_slice_uninit: vector data buffer is not aligned for T"
        );
        // SAFETY: `ptr` is non-null, aligned, and points to `self.row_count`
        // slots of `size_of::<T>()` bytes per caller's contract; `MaybeUninit<T>`
        // permits uninitialized bytes in NULL slots.
        unsafe { core::slice::from_raw_parts(ptr, self.row_count) }
    }

    /// Returns the validity bitmap as a slice of 64-bit words covering
    /// `self.row_count()` rows, or `None` if all rows are valid (`P7`).
    ///
    /// # Safety
    ///
    /// The underlying vector must remain valid for the lifetime of the returned
    /// slice.
    #[inline]
    pub const unsafe fn validity_words(&self) -> Option<&[u64]> {
        if self.validity.is_null() {
            return None;
        }
        let words = self.row_count.div_ceil(64);
        if words == 0 {
            return Some(&[]);
        }
        // SAFETY: `self.validity` is non-null and readable for `words` u64 words.
        Some(unsafe { core::slice::from_raw_parts(self.validity, words) })
    }

    /// Returns `true` if this vector has no validity mask (every row is valid).
    #[inline]
    #[must_use]
    pub const fn all_valid(&self) -> bool {
        self.validity.is_null()
    }

    /// A reader attached to no vector, for layout and accessor tests that never
    /// call FFI.
    #[cfg(test)]
    pub(crate) const fn detached(row_count: usize) -> Self {
        Self {
            vector: core::ptr::null_mut(),
            data: core::ptr::null(),
            validity: core::ptr::null_mut(),
            row_count,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pitfall L5: `read_bool` must treat any non-zero byte as `true` rather
    /// than reinterpret the byte as a Rust `bool` (UB for anything but 0/1).
    /// The reader is built over a local buffer, so this calls the real
    /// `read_bool` — and under Miri, would flag a `bool` transmute of `2`.
    #[test]
    fn read_bool_treats_every_non_zero_byte_as_true() {
        let data: [u8; 4] = [0, 1, 2, 255];
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: data.as_ptr(),
            validity: std::ptr::null_mut(),
            row_count: data.len(),
        };
        // SAFETY: every index is within `data`, which outlives `reader`.
        let read: Vec<bool> = (0..data.len())
            .map(|i| unsafe { reader.read_bool(i) })
            .collect();
        assert_eq!(read, [false, true, true, true]);
    }

    #[test]
    fn row_count_is_zero_for_empty_state() {
        // This exercises the struct layout; actual DuckDB integration is in tests/
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: std::ptr::null(),
            validity: std::ptr::null_mut(),
            row_count: 0,
        };
        assert_eq!(reader.row_count(), 0);
    }

    #[test]
    fn contains_bounds_checks_against_row_count() {
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: std::ptr::null(),
            validity: std::ptr::null_mut(),
            row_count: 3,
        };
        assert!(reader.contains(0));
        assert!(reader.contains(2));
        assert!(!reader.contains(3));
        assert!(!reader.contains(usize::MAX));
    }

    #[test]
    fn decimal_width_thresholds_match_duckdb_storage() {
        // DuckDB picks the physical type from the declared width:
        // <=4 -> INT16, <=9 -> INT32, <=18 -> INT64, <=38 -> INT128
        // (duckdb/common/types/decimal.hpp). Reading with the wrong width reads
        // the wrong number of bytes, so pin the boundaries.
        let mut buf = [0u8; 16];
        buf[..2].copy_from_slice(&(-1234_i16).to_ne_bytes());
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: buf.as_ptr(),
            validity: std::ptr::null_mut(),
            row_count: 1,
        };
        // SAFETY: `buf` holds one INT16 at index 0.
        assert_eq!(unsafe { reader.read_decimal(0, 4) }, -1234);

        let mut buf = [0u8; 16];
        buf[..4].copy_from_slice(&(-123_456_789_i32).to_ne_bytes());
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: buf.as_ptr(),
            validity: std::ptr::null_mut(),
            row_count: 1,
        };
        // SAFETY: `buf` holds one INT32 at index 0.
        assert_eq!(unsafe { reader.read_decimal(0, 9) }, -123_456_789);

        let mut buf = [0u8; 16];
        buf[..8].copy_from_slice(&(-1_234_567_890_123_456_789_i64).to_ne_bytes());
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: buf.as_ptr(),
            validity: std::ptr::null_mut(),
            row_count: 1,
        };
        // SAFETY: `buf` holds one INT64 at index 0.
        assert_eq!(
            unsafe { reader.read_decimal(0, 18) },
            -1_234_567_890_123_456_789
        );

        let value: i128 = -170_141_183_460_469_231_731_687_303_715_884_105_727;
        #[allow(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "splitting i128 into low and high u64 halves for raw hugeint byte buffer"
        )]
        let buf = hugeint_bytes(value as u64, (value >> 64) as u64);
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: buf.as_ptr(),
            validity: std::ptr::null_mut(),
            row_count: 1,
        };
        // SAFETY: `buf` holds one INT128 at index 0.
        assert_eq!(unsafe { reader.read_decimal(0, 38) }, value);
    }

    /// A `duckdb_hugeint` / `duckdb_uhugeint` as `DuckDB` lays it out: `lower`
    /// then `upper`, each in the target's byte order.
    fn hugeint_bytes(lower: u64, upper: u64) -> [u8; 16] {
        let mut buf = [0u8; 16];
        buf[..8].copy_from_slice(&lower.to_ne_bytes());
        buf[8..].copy_from_slice(&upper.to_ne_bytes());
        buf
    }

    #[test]
    fn u128_reads_the_lower_then_the_upper_half() {
        let value: u128 = (0xdead_beef_u128 << 64) | 0x1234_5678;
        let buf = hugeint_bytes(0x1234_5678, 0xdead_beef);
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: buf.as_ptr(),
            validity: std::ptr::null_mut(),
            row_count: 1,
        };
        // SAFETY: `buf` holds one UHUGEINT at index 0.
        assert_eq!(unsafe { reader.read_u128(0) }, value);
    }

    #[test]
    fn is_valid_when_validity_null() {
        // When validity is null, all rows are considered valid
        let reader = VectorReader {
            vector: std::ptr::null_mut(),
            data: std::ptr::null(),
            validity: std::ptr::null_mut(),
            row_count: 5,
        };
        // SAFETY: row 0 is in bounds (row_count = 5), validity is null (all valid)
        assert!(unsafe { reader.is_valid(0) });
        assert!(unsafe { reader.is_valid(4) });
    }

    /// `is_valid` tests a bit itself instead of calling
    /// `duckdb_validity_row_is_valid`. Held to the expression `duckdb.h` gives for
    /// `duckdb_vector_get_validity` (`mask[row / 64] & (1 << (row % 64))`) over three
    /// words, with masks that set and clear every position, so a wrong shift, word
    /// or polarity fails. The pointer arithmetic is also what Miri checks.
    #[test]
    fn is_valid_follows_the_documented_mask_layout() {
        let masks: [[u64; 3]; 6] = [
            [u64::MAX; 3],
            [0; 3],
            [
                0xAAAA_AAAA_AAAA_AAAA,
                0x5555_5555_5555_5555,
                0xAAAA_AAAA_AAAA_AAAA,
            ],
            [1, 1 << 63, 1],
            [u64::MAX ^ (1 << 63), 1 << 63, u64::MAX ^ 1],
            [
                0x0123_4567_89AB_CDEF,
                0xFEDC_BA98_7654_3210,
                0x8000_0000_0000_0001,
            ],
        ];
        for words in masks {
            let mut mask = words; // the reader aliases `mask`; the oracle reads `words`
            let reader = VectorReader {
                vector: std::ptr::null_mut(),
                data: std::ptr::null(),
                validity: mask.as_mut_ptr(),
                row_count: 192,
            };
            for row in 0..192 {
                let documented = words[row / 64] & (1 << (row % 64)) != 0;
                // SAFETY: `row < 192` is inside the three words of `mask`.
                let got = unsafe { reader.is_valid(row) };
                assert_eq!(got, documented, "row {row}, mask {words:x?}");
            }
        }
    }

    #[test]
    fn all_valid_reflects_whether_validity_mask_is_null() {
        let no_mask = VectorReader::detached(4);
        assert!(no_mask.all_valid());

        let mut mask = [u64::MAX];
        let with_mask = VectorReader {
            vector: std::ptr::null_mut(),
            data: std::ptr::null(),
            validity: mask.as_mut_ptr(),
            row_count: 4,
        };
        assert!(!with_mask.all_valid());
    }
}
