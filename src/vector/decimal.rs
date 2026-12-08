// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! [`DecimalWriter`] and [`DecimalReader`]: `DECIMAL` access whose width and
//! storage come from the vector's own type.

use crate::error::ExtensionError;
use crate::types::TypeId;
use crate::value::validate_unscaled_decimal;
use crate::vector::{VectorReader, VectorWriter};

/// Writes `DECIMAL` values into a vector, checked against the vector's own
/// type.
///
/// Made by [`VectorWriter::decimal`], which reads the vector's logical type
/// once and refuses anything but a `DECIMAL`. [`write`][Self::write] then
/// refuses an unscaled value with more digits than the type's width allows,
/// and stores the rest in the integer `DuckDB` uses for that width (`i16` up to
/// 4 digits, `i32` up to 9, `i64` up to 18, `i128` beyond). Neither the width
/// nor the storage is the caller's to get right, unlike
/// [`VectorWriter::write_decimal`], whose width argument also picks how many
/// bytes it writes.
///
/// The scale is fixed by the type too: [`scale`][Self::scale] says what it is,
/// and a result computed at another scale must be rescaled before it is
/// written.
///
/// ```rust,no_run
/// use quack_rs::vector::VectorWriter;
/// use libduckdb_sys::duckdb_vector;
///
/// /// Writes `cents` into a `DECIMAL(_, 2)` output vector, or NULL where the
/// /// value does not fit the column.
/// unsafe fn write_cents(output: duckdb_vector, cents: &[i128]) -> Result<(), String> {
///     let mut writer = unsafe { VectorWriter::from_vector(output) };
///     let mut decimal = writer.decimal().map_err(|e| e.to_string())?;
///     if decimal.scale() != 2 {
///         return Err(format!("expected scale 2, got {}", decimal.scale()));
///     }
///     for (row, &value) in cents.iter().enumerate() {
///         // SAFETY: `row` is below the output's row count.
///         if unsafe { decimal.write(row, value) }.is_err() {
///             unsafe { decimal.set_null(row) };
///         }
///     }
///     Ok(())
/// }
/// ```
#[derive(Debug)]
pub struct DecimalWriter<'w> {
    writer: &'w mut VectorWriter,
    width: u8,
    scale: u8,
}

impl VectorWriter {
    /// A [`DecimalWriter`] for this vector, whose width and scale are read from
    /// the vector's logical type.
    ///
    /// # Errors
    ///
    /// Returns an error if the vector's type is not `DECIMAL`, or if `DuckDB`
    /// reports a width outside `1..=38`.
    pub fn decimal(&mut self) -> Result<DecimalWriter<'_>, ExtensionError> {
        if self.as_raw().is_null() {
            return Err(ExtensionError::new(
                "VectorWriter::decimal: vector handle is null",
            ));
        }
        // SAFETY: `as_raw` is the valid non-null vector this writer's constructor
        // was given (its contract).
        let ty = unsafe { crate::vector::vector_get_column_type(self.as_raw()) };
        // SAFETY: `ty` is a live logical type this function owns. Using
        // `try_get_type_id` avoids panicking on unknown future `DUCKDB_TYPE`
        // discriminants (`PREC-05`).
        let (id, width, scale) =
            unsafe { (ty.try_get_type_id(), ty.decimal_width(), ty.decimal_scale()) };
        let (width, scale) = decimal_shape("VectorWriter::decimal", id, width, scale)?;
        Ok(DecimalWriter {
            writer: self,
            width,
            scale,
        })
    }
}

/// Reads `DECIMAL` values from a vector, checked against the vector's own
/// type (`PREC-05`).
///
/// Made by [`VectorReader::decimal`], which reads the vector's logical type
/// once and refuses anything but a valid `DECIMAL(width, scale)` (`1 <= width <= 38`,
/// `scale <= width`), preventing the stride mismatch footgun of passing the
/// wrong `width` to [`VectorReader::read_decimal`].
#[derive(Debug)]
pub struct DecimalReader<'r> {
    reader: &'r VectorReader,
    width: u8,
    scale: u8,
}

impl VectorReader {
    /// A [`DecimalReader`] for this vector, whose width and scale are read from
    /// the vector's logical type.
    ///
    /// # Errors
    ///
    /// Returns an error if the vector handle is null, the vector's type is not
    /// `DECIMAL`, or `DuckDB` reports an invalid width (`0` or `> 38`) or
    /// `scale > width`.
    pub fn decimal(&self) -> Result<DecimalReader<'_>, ExtensionError> {
        if self.as_raw().is_null() {
            return Err(ExtensionError::new(
                "VectorReader::decimal: vector handle is null",
            ));
        }
        // SAFETY: `as_raw` is the valid non-null vector this reader was created from.
        let ty = unsafe { crate::vector::vector_get_column_type(self.as_raw()) };
        // SAFETY: `ty` is a live logical type owned by this call.
        let (id, width, scale) =
            unsafe { (ty.try_get_type_id(), ty.decimal_width(), ty.decimal_scale()) };
        let (width, scale) = decimal_shape("VectorReader::decimal", id, width, scale)?;
        Ok(DecimalReader {
            reader: self,
            width,
            scale,
        })
    }
}

impl DecimalReader<'_> {
    /// The vector's `DECIMAL` width: how many digits it holds.
    #[must_use]
    pub const fn width(&self) -> u8 {
        self.width
    }

    /// The vector's `DECIMAL` scale: how many of the digits follow the point.
    #[must_use]
    pub const fn scale(&self) -> u8 {
        self.scale
    }

    /// Number of rows in the underlying vector.
    #[must_use]
    pub const fn row_count(&self) -> usize {
        self.reader.row_count()
    }

    /// Returns `true` if row `idx` is not NULL.
    ///
    /// # Safety
    ///
    /// `idx` must be less than [`row_count`][Self::row_count].
    #[inline]
    pub unsafe fn is_valid(&self, idx: usize) -> bool {
        // SAFETY: forwarded to VectorReader::is_valid under the same contract.
        unsafe { self.reader.is_valid(idx) }
    }

    /// Reads the unscaled `DECIMAL` integer at row `idx` using the vector's
    /// verified storage width.
    ///
    /// # Safety
    ///
    /// `idx` must be less than [`row_count`][Self::row_count].
    #[inline]
    pub const unsafe fn read(&self, idx: usize) -> i128 {
        // SAFETY: `idx` is in bounds per caller's contract and `self.width` was
        // verified from the vector's own logical type.
        unsafe { self.reader.read_decimal(idx, self.width) }
    }

    /// Reads row `idx` as `Some(unscaled)` when valid or `None` when SQL `NULL`.
    ///
    /// # Safety
    ///
    /// `idx` must be less than [`row_count`][Self::row_count].
    #[inline]
    pub unsafe fn read_opt(&self, idx: usize) -> Option<i128> {
        // SAFETY: `idx` is in bounds per caller's contract.
        if unsafe { self.is_valid(idx) } {
            // SAFETY: as above.
            Some(unsafe { self.read(idx) })
        } else {
            None
        }
    }
}

/// The width and scale a [`DecimalWriter`] or [`DecimalReader`] uses, from
/// what the vector's type reports: an error unless it is a `DECIMAL` of width
/// `1..=38` with `scale <= width`. Pure, so every branch is testable without
/// `DuckDB`.
fn decimal_shape(
    caller: &str,
    id: Option<TypeId>,
    width: u8,
    scale: u8,
) -> Result<(u8, u8), ExtensionError> {
    match id {
        Some(TypeId::Decimal) => {}
        Some(other) => {
            return Err(ExtensionError::new(format!(
                "{caller}: the vector's type is {}, not DECIMAL",
                other.sql_name()
            )));
        }
        None => {
            return Err(ExtensionError::new(format!(
                "{caller}: the vector has an unrecognised DuckDB type, not DECIMAL"
            )));
        }
    }
    if !(1..=38).contains(&width) {
        return Err(ExtensionError::new(format!(
            "{caller}: DuckDB reports a DECIMAL width of {width}, outside 1..=38"
        )));
    }
    if scale > width {
        return Err(ExtensionError::new(format!(
            "{caller}: DuckDB reports a DECIMAL scale of {scale} exceeding width {width}"
        )));
    }
    Ok((width, scale))
}

impl DecimalWriter<'_> {
    /// The vector's `DECIMAL` width: how many digits it holds.
    #[must_use]
    pub const fn width(&self) -> u8 {
        self.width
    }

    /// The vector's `DECIMAL` scale: how many of the digits follow the point.
    #[must_use]
    pub const fn scale(&self) -> u8 {
        self.scale
    }

    /// Writes the unscaled integer `unscaled` (the value times
    /// 10<sup>scale</sup>) at row `idx`.
    ///
    /// On `Err` nothing is written and row `idx` keeps whatever it held: report
    /// the error, or write a NULL with [`set_null`][Self::set_null], as the
    /// function's contract says.
    ///
    /// # Errors
    ///
    /// Returns an error if `|unscaled|` is `10^width` or more.
    ///
    /// # Safety
    ///
    /// `idx` must be within the vector's capacity.
    pub unsafe fn write(&mut self, idx: usize, unscaled: i128) -> Result<(), ExtensionError> {
        validate_unscaled_decimal(self.width, unscaled)?;
        // SAFETY: `idx` is within capacity (this function's contract); the
        // vector is a DECIMAL of exactly `self.width` (read from its type in
        // `VectorWriter::decimal`); `unscaled` fits that width (checked above).
        unsafe { self.writer.write_decimal(idx, self.width, unscaled) };
        Ok(())
    }

    /// Marks row `idx` as NULL, as [`VectorWriter::set_null`] does.
    ///
    /// # Safety
    ///
    /// `idx` must be within the vector's capacity.
    pub unsafe fn set_null(&mut self, idx: usize) {
        // SAFETY: forwarded; the same contract.
        unsafe { self.writer.set_null(idx) };
    }
}

#[cfg(test)]
mod tests {
    use super::{decimal_shape, DecimalReader, DecimalWriter};
    use crate::types::TypeId;
    use crate::vector::{VectorReader, VectorWriter};

    #[test]
    fn a_decimal_of_a_valid_width_gives_its_width_and_scale() {
        for (width, scale) in [(1, 0), (4, 2), (18, 18), (38, 0), (38, 38)] {
            assert_eq!(
                decimal_shape("VectorWriter::decimal", Some(TypeId::Decimal), width, scale)
                    .expect("valid"),
                (width, scale)
            );
        }
    }

    #[test]
    fn a_type_that_is_not_decimal_is_refused_whatever_it_reports() {
        for id in [
            TypeId::Integer,
            TypeId::HugeInt,
            TypeId::Double,
            TypeId::Varchar,
        ] {
            let err =
                decimal_shape("VectorWriter::decimal", Some(id), 4, 0).expect_err("not DECIMAL");
            assert!(
                err.to_string().contains(&format!(
                    "the vector's type is {}, not DECIMAL",
                    id.sql_name()
                )),
                "{err}"
            );
        }
        let err = decimal_shape("VectorReader::decimal", None, 4, 0)
            .expect_err("unknown type must return Err, not panic");
        assert!(err.to_string().contains("unrecognised"), "{err}");
    }

    #[test]
    fn a_decimal_width_outside_1_to_38_or_scale_past_width_is_refused() {
        for width in [0, 39, u8::MAX] {
            let err = decimal_shape("VectorWriter::decimal", Some(TypeId::Decimal), width, 0)
                .expect_err("bad width");
            assert!(
                err.to_string()
                    .contains(&format!("DECIMAL width of {width}, outside 1..=38")),
                "{err}"
            );
        }
        let err = decimal_shape("VectorReader::decimal", Some(TypeId::Decimal), 4, 5)
            .expect_err("scale > width must be refused");
        assert!(
            err.to_string().contains("scale of 5 exceeding width 4"),
            "{err}"
        );
    }

    #[test]
    fn the_writer_reports_the_width_and_scale_it_was_made_with() {
        let mut inner = VectorWriter::detached();
        let writer = DecimalWriter {
            writer: &mut inner,
            width: 7,
            scale: 3,
        };
        assert_eq!((writer.width(), writer.scale()), (7, 3));
    }

    #[test]
    fn the_reader_reports_the_width_scale_and_row_count_it_was_made_with() {
        let inner = VectorReader::detached(7);
        let reader = DecimalReader {
            reader: &inner,
            width: 10,
            scale: 3,
        };
        assert_eq!(
            (reader.width(), reader.scale(), reader.row_count()),
            (10, 3, 7)
        );
    }
}
