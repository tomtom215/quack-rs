// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! `MockVectorReader` — an in-memory mock input vector.

use super::{MockDuckValue, MockReadError, MockVectorReader};
use quack_rs::interval::DuckInterval;
use quack_rs::vector::VectorRead;

impl MockVectorReader {
    /// Creates a reader from an arbitrary sequence of `Option<MockDuckValue>`.
    ///
    /// `None` entries represent NULL rows.
    #[must_use]
    pub fn new(rows: impl IntoIterator<Item = Option<MockDuckValue>>) -> Self {
        Self {
            rows: rows.into_iter().collect(),
        }
    }

    /// Creates a reader from a sequence of `Option<i64>` values.
    ///
    /// Convenience constructor for `BIGINT` columns.
    #[must_use]
    pub fn from_i64s(values: impl IntoIterator<Item = Option<i64>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::I64)))
    }

    /// Creates a reader from a sequence of `Option<i32>` values.
    ///
    /// Convenience constructor for `INTEGER` columns.
    #[must_use]
    pub fn from_i32s(values: impl IntoIterator<Item = Option<i32>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::I32)))
    }

    /// Creates a reader from a sequence of `Option<f64>` values.
    ///
    /// Convenience constructor for `DOUBLE` columns.
    #[must_use]
    pub fn from_f64s(values: impl IntoIterator<Item = Option<f64>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::F64)))
    }

    /// Creates a reader from a sequence of `Option<bool>` values.
    ///
    /// Convenience constructor for `BOOLEAN` columns.
    #[must_use]
    pub fn from_bools(values: impl IntoIterator<Item = Option<bool>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::Bool)))
    }

    /// Creates a reader from a sequence of `Option<i8>` values.
    ///
    /// Convenience constructor for `TINYINT` columns.
    #[must_use]
    pub fn from_i8s(values: impl IntoIterator<Item = Option<i8>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::I8)))
    }

    /// Creates a reader from a sequence of `Option<i16>` values.
    ///
    /// Convenience constructor for `SMALLINT` columns.
    #[must_use]
    pub fn from_i16s(values: impl IntoIterator<Item = Option<i16>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::I16)))
    }

    /// Creates a reader from a sequence of `Option<u8>` values.
    ///
    /// Convenience constructor for `UTINYINT` columns.
    #[must_use]
    pub fn from_u8s(values: impl IntoIterator<Item = Option<u8>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::U8)))
    }

    /// Creates a reader from a sequence of `Option<u16>` values.
    ///
    /// Convenience constructor for `USMALLINT` columns.
    #[must_use]
    pub fn from_u16s(values: impl IntoIterator<Item = Option<u16>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::U16)))
    }

    /// Creates a reader from a sequence of `Option<u32>` values.
    ///
    /// Convenience constructor for `UINTEGER` columns.
    #[must_use]
    pub fn from_u32s(values: impl IntoIterator<Item = Option<u32>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::U32)))
    }

    /// Creates a reader from a sequence of `Option<u64>` values.
    ///
    /// Convenience constructor for `UBIGINT` columns.
    #[must_use]
    pub fn from_u64s(values: impl IntoIterator<Item = Option<u64>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::U64)))
    }

    /// Creates a reader from a sequence of `Option<f32>` values.
    ///
    /// Convenience constructor for `FLOAT` columns.
    #[must_use]
    pub fn from_f32s(values: impl IntoIterator<Item = Option<f32>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::F32)))
    }

    /// Creates a reader from a sequence of `Option<i128>` values.
    ///
    /// Convenience constructor for `HUGEINT` columns.
    #[must_use]
    pub fn from_i128s(values: impl IntoIterator<Item = Option<i128>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::I128)))
    }

    /// Creates a reader from a sequence of `Option<DuckInterval>` values.
    ///
    /// Convenience constructor for `INTERVAL` columns.
    #[must_use]
    pub fn from_intervals(values: impl IntoIterator<Item = Option<DuckInterval>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::Interval)))
    }

    /// Creates a reader from a sequence of `Option<&[u8]>` values.
    ///
    /// Convenience constructor for `BLOB` columns.
    #[must_use]
    pub fn from_blobs<'a>(values: impl IntoIterator<Item = Option<&'a [u8]>>) -> Self {
        Self::new(
            values
                .into_iter()
                .map(|v| v.map(|b| MockDuckValue::Blob(b.to_vec()))),
        )
    }

    /// Creates a reader from a sequence of `Option<&str>` values.
    ///
    /// Convenience constructor for `VARCHAR` columns.
    #[must_use]
    pub fn from_strs<'a>(values: impl IntoIterator<Item = Option<&'a str>>) -> Self {
        Self::new(
            values
                .into_iter()
                .map(|v| v.map(|s| MockDuckValue::Varchar(s.to_owned()))),
        )
    }

    /// Returns the number of rows in this reader.
    #[must_use]
    pub const fn row_count(&self) -> usize {
        self.rows.len()
    }

    /// Panics unless `idx` is a row of this reader, as a real vector requires.
    ///
    /// A real [`VectorReader`][quack_rs::vector::VectorReader] has no bounds
    /// check: reading past the chunk's row count is undefined behaviour. A mock
    /// that quietly answered "NULL" there would let an off-by-one row loop
    /// pass its unit tests and then read out of bounds in production, so the
    /// mock refuses it — as [`MockVectorWriter`][super::MockVectorWriter] does
    /// for writes past its capacity.
    #[track_caller]
    fn check_bounds(&self, idx: usize) {
        assert!(
            idx < self.rows.len(),
            "row {idx} is out of bounds for a mock reader of {} row(s); a real \
             DuckDB vector reader has no bounds check and reading past the chunk's \
             row count is undefined behaviour",
            self.rows.len()
        );
    }

    /// Returns `true` if row `idx` is not NULL.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn is_valid(&self, idx: usize) -> bool {
        self.check_bounds(idx);
        self.rows[idx].is_some()
    }

    /// Returns the raw value at row `idx`, or `None` if it is NULL.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn get(&self, idx: usize) -> Option<&MockDuckValue> {
        self.check_bounds(idx);
        self.rows[idx].as_ref()
    }

    // ── Typed getters ───────────────────────────────────────────────────────

    /// Returns the `BIGINT` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_i64(&self, idx: usize) -> Option<i64> {
        match self.get(idx) {
            Some(MockDuckValue::I64(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `INTEGER` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_i32(&self, idx: usize) -> Option<i32> {
        match self.get(idx) {
            Some(MockDuckValue::I32(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `DOUBLE` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_f64(&self, idx: usize) -> Option<f64> {
        match self.get(idx) {
            Some(MockDuckValue::F64(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `BOOLEAN` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_bool(&self, idx: usize) -> Option<bool> {
        match self.get(idx) {
            Some(MockDuckValue::Bool(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `VARCHAR` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_str(&self, idx: usize) -> Option<&str> {
        match self.get(idx) {
            Some(MockDuckValue::Varchar(s)) => Some(s.as_str()),
            _ => None,
        }
    }

    /// Returns the `INTERVAL` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_interval(&self, idx: usize) -> Option<DuckInterval> {
        match self.get(idx) {
            Some(MockDuckValue::Interval(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `TINYINT` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_i8(&self, idx: usize) -> Option<i8> {
        match self.get(idx) {
            Some(MockDuckValue::I8(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `SMALLINT` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_i16(&self, idx: usize) -> Option<i16> {
        match self.get(idx) {
            Some(MockDuckValue::I16(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `UTINYINT` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_u8(&self, idx: usize) -> Option<u8> {
        match self.get(idx) {
            Some(MockDuckValue::U8(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `USMALLINT` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_u16(&self, idx: usize) -> Option<u16> {
        match self.get(idx) {
            Some(MockDuckValue::U16(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `UINTEGER` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_u32(&self, idx: usize) -> Option<u32> {
        match self.get(idx) {
            Some(MockDuckValue::U32(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `UBIGINT` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_u64(&self, idx: usize) -> Option<u64> {
        match self.get(idx) {
            Some(MockDuckValue::U64(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `FLOAT` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_f32(&self, idx: usize) -> Option<f32> {
        match self.get(idx) {
            Some(MockDuckValue::F32(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `HUGEINT` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_i128(&self, idx: usize) -> Option<i128> {
        match self.get(idx) {
            Some(MockDuckValue::I128(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `BLOB` value at row `idx`, or `None` if NULL or wrong type.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_blob(&self, idx: usize) -> Option<&[u8]> {
        match self.get(idx) {
            Some(MockDuckValue::Blob(v)) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// Returns the `UUID`'s textual 128 bits at row `idx`, or `None` if NULL or
    /// wrong type.
    ///
    /// Undoes `DuckDB`'s top-bit flip exactly as
    /// [`VectorReader::read_uuid`][quack_rs::vector::VectorReader::read_uuid] does.
    /// [`try_get_i128`][Self::try_get_i128] returns the raw storage.
    ///
    /// # Panics
    ///
    /// Panics if `idx` is not less than [`row_count`][Self::row_count].
    #[must_use]
    #[track_caller]
    pub fn try_get_uuid(&self, idx: usize) -> Option<u128> {
        self.try_get_i128(idx)
            .map(quack_rs::vector::uuid_from_storage)
    }

    /// Creates a reader from `Option<u128>` values (`UHUGEINT`).
    #[must_use]
    pub fn from_u128s(values: impl IntoIterator<Item = Option<u128>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::U128)))
    }

    /// Creates a reader from `Option<i64>` `TIME_NS` values.
    #[must_use]
    pub fn from_time_ns(values: impl IntoIterator<Item = Option<i64>>) -> Self {
        Self::new(values.into_iter().map(|v| v.map(MockDuckValue::TimeNs)))
    }

    /// Creates a reader from `Option<i64>` `TIMESTAMPTZ_NS` values.
    #[must_use]
    pub fn from_timestamp_tz_ns(values: impl IntoIterator<Item = Option<i64>>) -> Self {
        Self::new(
            values
                .into_iter()
                .map(|v| v.map(MockDuckValue::TimestampTzNs)),
        )
    }

    /// Creates a reader from unscaled `DECIMAL` values with declared `width`.
    ///
    /// # Panics
    ///
    /// Panics if `width` is outside `1..=38` or any non-NULL value violates
    /// `|unscaled| < 10^width` (`MED-14`).
    #[must_use]
    #[track_caller]
    pub fn from_decimals(width: u8, values: impl IntoIterator<Item = Option<i128>>) -> Self {
        Self::new(values.into_iter().map(|v| {
            v.map(|unscaled| {
                if let Err(e) = super::writer::validate_decimal_unscaled(width, unscaled) {
                    panic!("MockVectorReader::from_decimals: {e}");
                }
                MockDuckValue::Decimal { unscaled, width }
            })
        }))
    }

    /// Creates a reader from canonical `BIT` byte slices.
    ///
    /// # Panics
    ///
    /// Panics if any non-NULL slice is not a canonical `DuckDB` `BIT` payload
    /// (`MED-14`).
    #[must_use]
    #[track_caller]
    pub fn from_bits<'a>(values: impl IntoIterator<Item = Option<&'a [u8]>>) -> Self {
        Self::new(values.into_iter().map(|v| {
            v.map(|b| {
                assert!(
                    super::writer::canonical_bit(b),
                    "MockVectorReader::from_bits: invalid BIT payload layout \
                     (need padding 0..=7 and data with high padding bits set)"
                );
                MockDuckValue::Bit(b.to_vec())
            })
        }))
    }

    /// Creates a reader from canonical `BIGNUM` byte slices.
    ///
    /// # Panics
    ///
    /// Panics if any non-NULL slice is not a canonical `DuckDB` `BIGNUM`
    /// payload (`MED-14`).
    #[must_use]
    #[track_caller]
    pub fn from_bignums<'a>(values: impl IntoIterator<Item = Option<&'a [u8]>>) -> Self {
        Self::new(values.into_iter().map(|v| {
            v.map(|b| {
                assert!(
                    super::writer::canonical_bignum(b),
                    "MockVectorReader::from_bignums: expected a three-byte header and a \
                     canonical BIGNUM magnitude"
                );
                MockDuckValue::Bignum(b.to_vec())
            })
        }))
    }

    /// Returns the `UHUGEINT` value at row `idx`, or `None` if NULL or wrong type.
    #[must_use]
    #[track_caller]
    pub fn try_get_u128(&self, idx: usize) -> Option<u128> {
        match self.get(idx) {
            Some(MockDuckValue::U128(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `TIME_NS` value at row `idx`, or `None` if NULL or wrong type.
    #[must_use]
    #[track_caller]
    pub fn try_get_time_ns(&self, idx: usize) -> Option<i64> {
        match self.get(idx) {
            Some(MockDuckValue::TimeNs(v) | MockDuckValue::I64(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the `TIMESTAMPTZ_NS` value at row `idx`, or `None` if NULL or wrong type.
    #[must_use]
    #[track_caller]
    pub fn try_get_timestamp_tz_ns(&self, idx: usize) -> Option<i64> {
        match self.get(idx) {
            Some(MockDuckValue::TimestampTzNs(v) | MockDuckValue::I64(v)) => Some(*v),
            _ => None,
        }
    }

    /// Returns the unscaled `DECIMAL` value at row `idx`, or `None` if NULL or wrong type.
    #[must_use]
    #[track_caller]
    pub fn try_get_decimal(&self, idx: usize) -> Option<i128> {
        match self.get(idx) {
            Some(MockDuckValue::Decimal { unscaled, .. }) => Some(*unscaled),
            _ => None,
        }
    }

    /// Returns the `BIT` bytes at row `idx`, or `None` if NULL or wrong type.
    #[must_use]
    #[track_caller]
    pub fn try_get_bit(&self, idx: usize) -> Option<&[u8]> {
        match self.get(idx) {
            Some(MockDuckValue::Bit(v)) => Some(v.as_slice()),
            _ => None,
        }
    }

    /// Returns the `BIGNUM` bytes at row `idx`, or `None` if NULL or wrong type.
    #[must_use]
    #[track_caller]
    pub fn try_get_bignum(&self, idx: usize) -> Option<&[u8]> {
        match self.get(idx) {
            Some(MockDuckValue::Bignum(v)) => Some(v.as_slice()),
            _ => None,
        }
    }

    // ── Checked reads distinguishing OOB vs NULL vs wrong type ───────────────

    /// Fetches the value at `idx`, distinguishing out-of-bounds from SQL NULL.
    ///
    /// # Errors
    ///
    /// Returns [`MockReadError::OutOfBounds`] if `idx >= self.row_count()`, or
    /// [`MockReadError::Null`] if row `idx` is SQL `NULL`.
    pub fn get_checked(&self, idx: usize) -> Result<&MockDuckValue, MockReadError> {
        match self.rows.get(idx) {
            None => Err(MockReadError::OutOfBounds {
                row: idx,
                len: self.rows.len(),
            }),
            Some(None) => Err(MockReadError::Null { row: idx }),
            Some(Some(val)) => Ok(val),
        }
    }

    /// Reads an `i64` (`BIGINT`), returning [`MockReadError`] on OOB, NULL, or wrong type.
    ///
    /// # Errors
    ///
    /// Returns [`MockReadError`] if `idx` is out of bounds, SQL `NULL`, or holds
    /// a variant other than [`MockDuckValue::I64`].
    pub fn read_i64_checked(&self, idx: usize) -> Result<i64, MockReadError> {
        match self.get_checked(idx)? {
            MockDuckValue::I64(v) => Ok(*v),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "BIGINT",
                actual: other.type_name(),
            }),
        }
    }

    /// Reads an `i32` (`INTEGER`), returning [`MockReadError`] on OOB, NULL, or wrong type.
    ///
    /// # Errors
    ///
    /// Returns [`MockReadError`] if `idx` is out of bounds, SQL `NULL`, or holds
    /// a variant other than [`MockDuckValue::I32`].
    pub fn read_i32_checked(&self, idx: usize) -> Result<i32, MockReadError> {
        match self.get_checked(idx)? {
            MockDuckValue::I32(v) => Ok(*v),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "INTEGER",
                actual: other.type_name(),
            }),
        }
    }

    /// Reads an `f64` (`DOUBLE`), returning [`MockReadError`] on OOB, NULL, or wrong type.
    ///
    /// # Errors
    ///
    /// Returns [`MockReadError`] if `idx` is out of bounds, SQL `NULL`, or holds
    /// a variant other than [`MockDuckValue::F64`].
    pub fn read_f64_checked(&self, idx: usize) -> Result<f64, MockReadError> {
        match self.get_checked(idx)? {
            MockDuckValue::F64(v) => Ok(*v),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "DOUBLE",
                actual: other.type_name(),
            }),
        }
    }

    /// Reads a `&str` (`VARCHAR`), returning [`MockReadError`] on OOB, NULL, or wrong type.
    ///
    /// # Errors
    ///
    /// Returns [`MockReadError`] if `idx` is out of bounds, SQL `NULL`, or holds
    /// a variant other than [`MockDuckValue::Varchar`].
    pub fn read_str_checked(&self, idx: usize) -> Result<&str, MockReadError> {
        match self.get_checked(idx)? {
            MockDuckValue::Varchar(s) => Ok(s.as_str()),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "VARCHAR",
                actual: other.type_name(),
            }),
        }
    }
}

#[track_caller]
fn unwrap_mock<T>(res: Result<T, MockReadError>) -> T {
    match res {
        Ok(v) => v,
        Err(e) => panic!("MockVectorReader::VectorRead failed: {e}"),
    }
}

impl VectorRead for MockVectorReader {
    fn row_count(&self) -> usize {
        Self::row_count(self)
    }

    unsafe fn is_valid(&self, idx: usize) -> bool {
        Self::is_valid(self, idx)
    }

    unsafe fn read_i8(&self, idx: usize) -> i8 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::I8(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "TINYINT",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_i16(&self, idx: usize) -> i16 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::I16(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "SMALLINT",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_i32(&self, idx: usize) -> i32 {
        unwrap_mock(self.read_i32_checked(idx))
    }

    unsafe fn read_i64(&self, idx: usize) -> i64 {
        unwrap_mock(self.read_i64_checked(idx))
    }

    unsafe fn read_i128(&self, idx: usize) -> i128 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::I128(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "HUGEINT",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_u8(&self, idx: usize) -> u8 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::U8(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "UTINYINT",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_u16(&self, idx: usize) -> u16 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::U16(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "USMALLINT",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_u32(&self, idx: usize) -> u32 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::U32(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "UINTEGER",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_u64(&self, idx: usize) -> u64 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::U64(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "UBIGINT",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_u128(&self, idx: usize) -> u128 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::U128(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "UHUGEINT",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_f32(&self, idx: usize) -> f32 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::F32(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "FLOAT",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_f64(&self, idx: usize) -> f64 {
        unwrap_mock(self.read_f64_checked(idx))
    }

    unsafe fn read_bool(&self, idx: usize) -> bool {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::Bool(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "BOOLEAN",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_str(&self, idx: usize) -> &str {
        unwrap_mock(self.read_str_checked(idx))
    }

    unsafe fn read_blob(&self, idx: usize) -> &[u8] {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::Blob(x) => Ok(x.as_slice()),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "BLOB",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_date(&self, idx: usize) -> i32 {
        unwrap_mock(self.read_i32_checked(idx))
    }

    unsafe fn read_time(&self, idx: usize) -> i64 {
        unwrap_mock(self.read_i64_checked(idx))
    }

    unsafe fn read_time_ns(&self, idx: usize) -> i64 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::TimeNs(x) | MockDuckValue::I64(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "TIME_NS",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_timestamp(&self, idx: usize) -> i64 {
        unwrap_mock(self.read_i64_checked(idx))
    }

    unsafe fn read_timestamp_tz_ns(&self, idx: usize) -> i64 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::TimestampTzNs(x) | MockDuckValue::I64(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "TIMESTAMPTZ_NS",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_interval(&self, idx: usize) -> DuckInterval {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::Interval(x) => Ok(*x),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "INTERVAL",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_uuid(&self, idx: usize) -> u128 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::I128(x) => Ok(quack_rs::vector::uuid_from_storage(*x)),
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "UUID (HUGEINT)",
                actual: other.type_name(),
            }),
        }))
    }

    unsafe fn read_decimal(&self, idx: usize, width: u8) -> i128 {
        unwrap_mock(self.get_checked(idx).and_then(|v| match v {
            MockDuckValue::Decimal {
                unscaled,
                width: w,
            } => {
                assert_eq!(
                    *w, width,
                    "MockVectorReader::read_decimal width mismatch at row {idx}: stored {w}, requested {width}"
                );
                Ok(*unscaled)
            }
            other => Err(MockReadError::WrongType {
                row: idx,
                expected: "DECIMAL",
                actual: other.type_name(),
            }),
        }))
    }
}
