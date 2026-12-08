// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Shared [`VectorRead`] and [`VectorWrite`] traits implemented by both real
//! `DuckDB` vectors ([`VectorReader`], [`VectorWriter`]) and in-memory test
//! doubles (`MockVectorReader` / `MockVectorWriter` in `quack-rs-tools`).
//!
//! Writing a callback's row loop generically over `R: VectorRead` and
//! `W: VectorWrite` lets the exact same production code run against mock
//! vectors in `cargo test` and against real `DuckDB` vectors at zero cost via
//! monomorphization.

use crate::interval::DuckInterval;
use crate::vector::{VectorReader, VectorWriter};

/// Common read interface for a typed columnar vector.
///
/// Implemented by [`VectorReader`] (live `DuckDB` chunks) and
/// `quack_rs_tools::testing::MockVectorReader` (pure-Rust unit tests).
pub trait VectorRead {
    /// Returns the number of rows in this vector.
    fn row_count(&self) -> usize;

    /// Returns `true` if row `idx` is not NULL.
    ///
    /// # Safety
    ///
    /// `idx` must be less than [`row_count`][Self::row_count].
    unsafe fn is_valid(&self, idx: usize) -> bool;

    /// Reads a `TINYINT` (`i8`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `TINYINT`.
    unsafe fn read_i8(&self, idx: usize) -> i8;

    /// Reads a `SMALLINT` (`i16`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `SMALLINT`.
    unsafe fn read_i16(&self, idx: usize) -> i16;

    /// Reads an `INTEGER` (`i32`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `INTEGER`.
    unsafe fn read_i32(&self, idx: usize) -> i32;

    /// Reads a `BIGINT` (`i64`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `BIGINT`.
    unsafe fn read_i64(&self, idx: usize) -> i64;

    /// Reads a `HUGEINT` (`i128`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `HUGEINT`.
    unsafe fn read_i128(&self, idx: usize) -> i128;

    /// Reads a `UTINYINT` (`u8`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `UTINYINT`.
    unsafe fn read_u8(&self, idx: usize) -> u8;

    /// Reads a `USMALLINT` (`u16`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `USMALLINT`.
    unsafe fn read_u16(&self, idx: usize) -> u16;

    /// Reads a `UINTEGER` (`u32`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `UINTEGER`.
    unsafe fn read_u32(&self, idx: usize) -> u32;

    /// Reads a `UBIGINT` (`u64`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `UBIGINT`.
    unsafe fn read_u64(&self, idx: usize) -> u64;

    /// Reads a `UHUGEINT` (`u128`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `UHUGEINT`.
    unsafe fn read_u128(&self, idx: usize) -> u128;

    /// Reads a `FLOAT` (`f32`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `FLOAT`.
    unsafe fn read_f32(&self, idx: usize) -> f32;

    /// Reads a `DOUBLE` (`f64`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `DOUBLE`.
    unsafe fn read_f64(&self, idx: usize) -> f64;

    /// Reads a `BOOLEAN` at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `BOOLEAN`.
    unsafe fn read_bool(&self, idx: usize) -> bool;

    /// Reads a `VARCHAR` slice at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `VARCHAR`.
    unsafe fn read_str(&self, idx: usize) -> &str;

    /// Reads a `BLOB` byte slice at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `BLOB`.
    unsafe fn read_blob(&self, idx: usize) -> &[u8];

    /// Reads a `DATE` (days since Unix epoch) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `DATE`.
    unsafe fn read_date(&self, idx: usize) -> i32;

    /// Reads a `TIME` (microseconds since midnight) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `TIME`.
    unsafe fn read_time(&self, idx: usize) -> i64;

    /// Reads a `TIME_NS` (nanoseconds since midnight) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `TIME_NS`.
    unsafe fn read_time_ns(&self, idx: usize) -> i64;

    /// Reads a `TIMESTAMP` (microseconds since Unix epoch) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `TIMESTAMP`.
    unsafe fn read_timestamp(&self, idx: usize) -> i64;

    /// Reads a `TIMESTAMPTZ_NS` (nanoseconds since Unix epoch) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `TIMESTAMPTZ_NS`.
    unsafe fn read_timestamp_tz_ns(&self, idx: usize) -> i64;

    /// Reads an `INTERVAL` at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `INTERVAL`.
    unsafe fn read_interval(&self, idx: usize) -> DuckInterval;

    /// Reads a `UUID`'s 128 textual bits at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `UUID`.
    unsafe fn read_uuid(&self, idx: usize) -> u128;

    /// Reads an unscaled `DECIMAL(width, scale)` integer at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx < self.row_count()`, the row is valid, and the column has type `DECIMAL`
    /// with declared `width`.
    unsafe fn read_decimal(&self, idx: usize, width: u8) -> i128;
}

/// Common write interface for a typed columnar vector.
///
/// Implemented by [`VectorWriter`] (live `DuckDB` output vectors) and
/// `quack_rs_tools::testing::MockVectorWriter` (pure-Rust unit tests).
pub trait VectorWrite {
    /// Marks row `idx` as SQL NULL.
    ///
    /// # Safety
    ///
    /// `idx` must be within the vector's capacity.
    unsafe fn set_null(&mut self, idx: usize);

    /// Marks row `idx` as valid (non-NULL).
    ///
    /// # Safety
    ///
    /// `idx` must be within the vector's capacity.
    unsafe fn set_valid(&mut self, idx: usize);

    /// Writes a `TINYINT` (`i8`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `TINYINT`.
    unsafe fn write_i8(&mut self, idx: usize, value: i8);

    /// Writes a `SMALLINT` (`i16`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `SMALLINT`.
    unsafe fn write_i16(&mut self, idx: usize, value: i16);

    /// Writes an `INTEGER` (`i32`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `INTEGER`.
    unsafe fn write_i32(&mut self, idx: usize, value: i32);

    /// Writes a `BIGINT` (`i64`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `BIGINT`.
    unsafe fn write_i64(&mut self, idx: usize, value: i64);

    /// Writes a `HUGEINT` (`i128`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `HUGEINT`.
    unsafe fn write_i128(&mut self, idx: usize, value: i128);

    /// Writes a `UTINYINT` (`u8`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `UTINYINT`.
    unsafe fn write_u8(&mut self, idx: usize, value: u8);

    /// Writes a `USMALLINT` (`u16`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `USMALLINT`.
    unsafe fn write_u16(&mut self, idx: usize, value: u16);

    /// Writes a `UINTEGER` (`u32`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `UINTEGER`.
    unsafe fn write_u32(&mut self, idx: usize, value: u32);

    /// Writes a `UBIGINT` (`u64`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `UBIGINT`.
    unsafe fn write_u64(&mut self, idx: usize, value: u64);

    /// Writes a `UHUGEINT` (`u128`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `UHUGEINT`.
    unsafe fn write_u128(&mut self, idx: usize, value: u128);

    /// Writes a `FLOAT` (`f32`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `FLOAT`.
    unsafe fn write_f32(&mut self, idx: usize, value: f32);

    /// Writes a `DOUBLE` (`f64`) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `DOUBLE`.
    unsafe fn write_f64(&mut self, idx: usize, value: f64);

    /// Writes a `BOOLEAN` at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `BOOLEAN`.
    unsafe fn write_bool(&mut self, idx: usize, value: bool);

    /// Writes a `VARCHAR` at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `VARCHAR`.
    unsafe fn write_varchar(&mut self, idx: usize, value: &str);

    /// Writes a `BLOB` at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `BLOB`.
    unsafe fn write_blob(&mut self, idx: usize, value: &[u8]);

    /// Writes a `DATE` (days since Unix epoch) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `DATE`.
    unsafe fn write_date(&mut self, idx: usize, days_since_epoch: i32);

    /// Writes a `TIME` (microseconds since midnight) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `TIME`.
    unsafe fn write_time(&mut self, idx: usize, micros_since_midnight: i64);

    /// Writes a `TIME_NS` (nanoseconds since midnight) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `TIME_NS`.
    unsafe fn write_time_ns(&mut self, idx: usize, nanos_since_midnight: i64);

    /// Writes a `TIMESTAMP` (microseconds since Unix epoch) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `TIMESTAMP`.
    unsafe fn write_timestamp(&mut self, idx: usize, micros_since_epoch: i64);

    /// Writes a `TIMESTAMPTZ_NS` (nanoseconds since Unix epoch) at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `TIMESTAMPTZ_NS`.
    unsafe fn write_timestamp_tz_ns(&mut self, idx: usize, nanos_since_epoch: i64);

    /// Writes an `INTERVAL` at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `INTERVAL`.
    unsafe fn write_interval(&mut self, idx: usize, value: DuckInterval);

    /// Writes a `UUID`'s 128 textual bits at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `UUID`.
    unsafe fn write_uuid(&mut self, idx: usize, bits: u128);

    /// Writes an unscaled `DECIMAL(width, scale)` integer at row `idx`.
    ///
    /// # Safety
    ///
    /// `idx` must be in bounds and the output vector must have type `DECIMAL`
    /// with declared `width`.
    unsafe fn write_decimal(&mut self, idx: usize, width: u8, unscaled: i128);
}

impl VectorRead for VectorReader {
    #[inline]
    fn row_count(&self) -> usize {
        Self::row_count(self)
    }

    #[inline]
    unsafe fn is_valid(&self, idx: usize) -> bool {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::is_valid(self, idx) }
    }

    #[inline]
    unsafe fn read_i8(&self, idx: usize) -> i8 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_i8(self, idx) }
    }

    #[inline]
    unsafe fn read_i16(&self, idx: usize) -> i16 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_i16(self, idx) }
    }

    #[inline]
    unsafe fn read_i32(&self, idx: usize) -> i32 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_i32(self, idx) }
    }

    #[inline]
    unsafe fn read_i64(&self, idx: usize) -> i64 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_i64(self, idx) }
    }

    #[inline]
    unsafe fn read_i128(&self, idx: usize) -> i128 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_i128(self, idx) }
    }

    #[inline]
    unsafe fn read_u8(&self, idx: usize) -> u8 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_u8(self, idx) }
    }

    #[inline]
    unsafe fn read_u16(&self, idx: usize) -> u16 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_u16(self, idx) }
    }

    #[inline]
    unsafe fn read_u32(&self, idx: usize) -> u32 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_u32(self, idx) }
    }

    #[inline]
    unsafe fn read_u64(&self, idx: usize) -> u64 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_u64(self, idx) }
    }

    #[inline]
    unsafe fn read_u128(&self, idx: usize) -> u128 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_u128(self, idx) }
    }

    #[inline]
    unsafe fn read_f32(&self, idx: usize) -> f32 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_f32(self, idx) }
    }

    #[inline]
    unsafe fn read_f64(&self, idx: usize) -> f64 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_f64(self, idx) }
    }

    #[inline]
    unsafe fn read_bool(&self, idx: usize) -> bool {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_bool(self, idx) }
    }

    #[inline]
    unsafe fn read_str(&self, idx: usize) -> &str {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_str(self, idx) }
    }

    #[inline]
    unsafe fn read_blob(&self, idx: usize) -> &[u8] {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_blob(self, idx) }
    }

    #[inline]
    unsafe fn read_date(&self, idx: usize) -> i32 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_date(self, idx) }
    }

    #[inline]
    unsafe fn read_time(&self, idx: usize) -> i64 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_time(self, idx) }
    }

    #[inline]
    unsafe fn read_time_ns(&self, idx: usize) -> i64 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_time_ns(self, idx) }
    }

    #[inline]
    unsafe fn read_timestamp(&self, idx: usize) -> i64 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_timestamp(self, idx) }
    }

    #[inline]
    unsafe fn read_timestamp_tz_ns(&self, idx: usize) -> i64 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_timestamp_tz_ns(self, idx) }
    }

    #[inline]
    unsafe fn read_interval(&self, idx: usize) -> DuckInterval {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_interval(self, idx) }
    }

    #[inline]
    unsafe fn read_uuid(&self, idx: usize) -> u128 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_uuid(self, idx) }
    }

    #[inline]
    unsafe fn read_decimal(&self, idx: usize, width: u8) -> i128 {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::read_decimal(self, idx, width) }
    }
}

impl VectorWrite for VectorWriter {
    #[inline]
    unsafe fn set_null(&mut self, idx: usize) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::set_null(self, idx) };
    }

    #[inline]
    unsafe fn set_valid(&mut self, idx: usize) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::set_valid(self, idx) };
    }

    #[inline]
    unsafe fn write_i8(&mut self, idx: usize, value: i8) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_i8(self, idx, value) };
    }

    #[inline]
    unsafe fn write_i16(&mut self, idx: usize, value: i16) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_i16(self, idx, value) };
    }

    #[inline]
    unsafe fn write_i32(&mut self, idx: usize, value: i32) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_i32(self, idx, value) };
    }

    #[inline]
    unsafe fn write_i64(&mut self, idx: usize, value: i64) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_i64(self, idx, value) };
    }

    #[inline]
    unsafe fn write_i128(&mut self, idx: usize, value: i128) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_i128(self, idx, value) };
    }

    #[inline]
    unsafe fn write_u8(&mut self, idx: usize, value: u8) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_u8(self, idx, value) };
    }

    #[inline]
    unsafe fn write_u16(&mut self, idx: usize, value: u16) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_u16(self, idx, value) };
    }

    #[inline]
    unsafe fn write_u32(&mut self, idx: usize, value: u32) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_u32(self, idx, value) };
    }

    #[inline]
    unsafe fn write_u64(&mut self, idx: usize, value: u64) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_u64(self, idx, value) };
    }

    #[inline]
    unsafe fn write_u128(&mut self, idx: usize, value: u128) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_u128(self, idx, value) };
    }

    #[inline]
    unsafe fn write_f32(&mut self, idx: usize, value: f32) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_f32(self, idx, value) };
    }

    #[inline]
    unsafe fn write_f64(&mut self, idx: usize, value: f64) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_f64(self, idx, value) };
    }

    #[inline]
    unsafe fn write_bool(&mut self, idx: usize, value: bool) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_bool(self, idx, value) };
    }

    #[inline]
    unsafe fn write_varchar(&mut self, idx: usize, value: &str) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_varchar(self, idx, value) };
    }

    #[inline]
    unsafe fn write_blob(&mut self, idx: usize, value: &[u8]) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_blob(self, idx, value) };
    }

    #[inline]
    unsafe fn write_date(&mut self, idx: usize, days_since_epoch: i32) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_date(self, idx, days_since_epoch) };
    }

    #[inline]
    unsafe fn write_time(&mut self, idx: usize, micros_since_midnight: i64) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_time(self, idx, micros_since_midnight) };
    }

    #[inline]
    unsafe fn write_time_ns(&mut self, idx: usize, nanos_since_midnight: i64) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_time_ns(self, idx, nanos_since_midnight) };
    }

    #[inline]
    unsafe fn write_timestamp(&mut self, idx: usize, micros_since_epoch: i64) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_timestamp(self, idx, micros_since_epoch) };
    }

    #[inline]
    unsafe fn write_timestamp_tz_ns(&mut self, idx: usize, nanos_since_epoch: i64) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_timestamp_tz_ns(self, idx, nanos_since_epoch) };
    }

    #[inline]
    unsafe fn write_interval(&mut self, idx: usize, value: DuckInterval) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_interval(self, idx, value) };
    }

    #[inline]
    unsafe fn write_uuid(&mut self, idx: usize, bits: u128) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_uuid(self, idx, bits) };
    }

    #[inline]
    unsafe fn write_decimal(&mut self, idx: usize, width: u8, unscaled: i128) {
        // SAFETY: forwarded from trait contract.
        unsafe { Self::write_decimal(self, idx, width, unscaled) };
    }
}

#[cfg(test)]
mod tests {
    use super::VectorRead;
    use crate::vector::VectorReader;

    #[test]
    fn vector_read_row_count_delegates_to_vector_reader() {
        let reader = VectorReader::detached(5);
        assert_eq!(VectorRead::row_count(&reader), 5);
    }
}
