// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! RAII wrapper around `DuckDB` values (`duckdb_value`).
//!
//! [`Value`] provides safe, typed access to `DuckDB` values returned from bind
//! parameter extraction, configuration options, and other APIs. It automatically
//! calls [`duckdb_destroy_value`] on drop, eliminating the manual cleanup that
//! every extension author currently has to remember.
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::value::Value;
//! use quack_rs::table::BindInfo;
//! use libduckdb_sys::duckdb_bind_info;
//!
//! unsafe extern "C" fn my_bind(info: duckdb_bind_info) {
//!     let bind = unsafe { BindInfo::new(info) };
//!     // RAII: Value is destroyed automatically when it goes out of scope.
//!     let val = unsafe { Value::from_raw(bind.get_parameter(0)) };
//!     if let Ok(s) = val.as_str() {
//!         // use s...
//!     }
//! }
//! ```

mod bits;
mod blob;
mod cast;
mod checks;
mod composite;
mod defaults;
mod getters;
mod hugeint;
mod nested;
mod render_guard;
mod scalars;
mod temporal;
pub(crate) mod temporal_checks;

pub(crate) use checks::{validate_decimal, validate_unscaled_decimal};

// Re-exported unqualified so the eight call sites across this module and
// `query` keep their existing `crate::value::hugeint_from_i128` paths.
pub(crate) use hugeint::{
    hugeint_from_i128, hugeint_to_i128, uhugeint_from_u128, uhugeint_to_u128,
};

use std::ffi::CStr;
use std::os::raw::c_char;

#[cfg(feature = "duckdb-1-5")]
use libduckdb_sys::duckdb_value_to_string;
use libduckdb_sys::{duckdb_destroy_value, duckdb_free, duckdb_get_varchar, duckdb_value};

use crate::error::ExtensionError;

/// An owned, RAII-managed `DuckDB` value.
///
/// When dropped, the underlying `duckdb_value` handle is destroyed via
/// [`duckdb_destroy_value`]. This eliminates the manual `duckdb_destroy_value`
/// calls that are easy to forget and lead to memory leaks.
///
/// # Creation
///
/// Obtain a `Value` from:
/// - [`BindInfo::get_parameter_value`][crate::table::BindInfo::get_parameter_value]
/// - [`BindInfo::get_named_parameter_value`][crate::table::BindInfo::get_named_parameter_value]
/// - [`Value::from_raw`] (escape hatch for raw `duckdb_value` handles)
///
/// # Extraction
///
/// Use typed accessors to extract the underlying data:
/// - [`as_str`][Value::as_str] — any scalar rendered as text → `Result<String>`
/// - [`as_blob`][Value::as_blob] — BLOB → `Result<Vec<u8>>`
/// - [`as_i32`][Value::as_i32] — cast to INTEGER → `Option<i32>`
/// - [`as_i64`][Value::as_i64] — cast to BIGINT → `Option<i64>`
/// - [`as_f32`][Value::as_f32] — cast to FLOAT → `Option<f32>`
/// - [`as_f64`][Value::as_f64] — cast to DOUBLE → `Option<f64>`
/// - [`as_bool`][Value::as_bool] — cast to BOOLEAN → `Option<bool>`
/// - [`as_bit`][Value::as_bit] / [`as_bignum`][Value::as_bignum] — BIT and
///   BIGNUM, which the C getters would abort the process on for a `NULL`
/// - [`try_cast`][Value::try_cast] — cast to any [`LogicalType`][crate::types::LogicalType],
///   nested ones included; [`array_items`][Value::array_items] reads an
///   `ARRAY`, which [`list_items`][Value::list_items] cannot
///
/// No accessor calls into `DuckDB` for a null handle or a SQL `NULL` — the
/// scalar getters return `None`, `as_str`/`as_blob` an error — and none
/// modifies the value. The `as_*_or(default)` forms (e.g.
/// [`as_i64_or`][Value::as_i64_or]) fold every `None` into a default.
pub struct Value {
    raw: duckdb_value,
}

impl Value {
    /// Wraps a raw `duckdb_value` handle.
    ///
    /// The returned `Value` takes ownership and will call `duckdb_destroy_value`
    /// on drop.
    ///
    /// # Safety
    ///
    /// `raw` must be a valid `duckdb_value` obtained from a `DuckDB` API call
    /// (e.g., `duckdb_bind_get_parameter`). The caller must not destroy the
    /// value after passing it to this function.
    #[inline]
    #[must_use]
    pub const unsafe fn from_raw(raw: duckdb_value) -> Self {
        Self { raw }
    }

    /// Extracts the value as a `String` (VARCHAR).
    ///
    /// Internally calls `duckdb_get_varchar` and frees the returned C string
    /// with `duckdb_free`. Returns an error if the string is not valid UTF-8
    /// or if the value handle is null.
    ///
    /// # Embedded NUL bytes
    ///
    /// `duckdb_get_varchar` returns a NUL-terminated `char *`, so a value whose
    /// text contains an interior NUL is **truncated at the first one**. `DuckDB`
    /// itself stores the full bytes; only this read path is limited. If the text
    /// may contain NULs, keep it in a `BLOB` and use
    /// [`as_blob`][Self::as_blob].
    ///
    /// # A `UNION` renders as its member
    ///
    /// The text is the value cast to `VARCHAR`, as SQL casts it, so a `UNION`
    /// renders as its active member alone: `union_value(a := 5)` as `"5"`,
    /// with the tag gone, and a `UNION` whose member is `NULL` as the text
    /// `"NULL"` — returned as text, not as an error, because the `UNION`
    /// itself is not SQL `NULL`. The `Debug` form keeps the tag.
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if the handle is null, the value is SQL `NULL`
    /// (`duckdb_get_varchar` would throw on it, aborting the process), the
    /// text is not valid UTF-8, or the value holds something `DuckDB` cannot
    /// render — see [`UNRENDERABLE`]. `DuckDB` builds such values from
    /// ordinary SQL (`make_timestamp(-9223372036854775808)`, or, before 2.0,
    /// `sum` over a `DECIMAL(38, s)` column), and rendering one throws through the C API,
    /// which aborted the process.
    pub fn as_str(&self) -> Result<String, ExtensionError> {
        if self.raw.is_null() {
            return Err(ExtensionError::new("Value is null"));
        }
        if self.is_sql_null() {
            return Err(ExtensionError::new("Value is SQL NULL"));
        }
        if !self.renderable() {
            return Err(ExtensionError::new(UNRENDERABLE));
        }
        // SAFETY: self.raw is a valid duckdb_value per constructor contract.
        let c_str: *mut c_char = unsafe { duckdb_get_varchar(self.raw) };
        if c_str.is_null() {
            return Err(ExtensionError::new("duckdb_get_varchar returned null"));
        }
        // SAFETY: c_str is a valid null-terminated C string allocated by DuckDB.
        let result = unsafe { CStr::from_ptr(c_str) }
            .to_str()
            .map(str::to_owned)
            .map_err(|_| ExtensionError::new("Value contains invalid UTF-8"));
        // SAFETY: c_str was allocated by DuckDB and must be freed with duckdb_free.
        unsafe { duckdb_free(c_str.cast()) };
        result
    }

    /// Returns the **SQL literal** representation of this value, as `DuckDB`
    /// would render it (`DuckDB` 1.5.0+).
    ///
    /// Note "SQL literal", not "text". A VARCHAR comes back quoted and typed
    /// values carry an explicit cast:
    ///
    /// | Value | `display_string()` |
    /// |-------|--------------------|
    /// | `Value::varchar("hello")` | `'hello'` |
    /// | `Value::bigint(-42)` | `-42` |
    /// | `Value::date(0)` | `'1970-01-01'::DATE` |
    /// | `Value::timestamp(0)` | `'1970-01-01 00:00:00'::TIMESTAMP` |
    ///
    /// The exact text is `DuckDB`'s `Value::ToSQLString`, which changes
    /// between releases. From 2.0.0 a typed `NULL` and a nested value carry
    /// their type as well: a `UNION` whose member is `NULL` renders as
    /// `union_value(a := NULL::INTEGER)::UNION(a INTEGER)`, where 1.x
    /// rendered `union_value(a := NULL)`.
    ///
    /// Use [`as_str`][Self::as_str] for a VARCHAR's contents. This is for
    /// diagnostics and error messages, where it works for any value type.
    ///
    /// A NUL can terminate the C API string inside a quoted literal, even
    /// in a nested value. Such incomplete output returns `None`. For SQL
    /// parameters use [`crate::query::PreparedStatement::bind_str`] instead.
    ///
    /// Returns `None` if the handle is null, the rendered text is not valid
    /// UTF-8, or the value is one `DuckDB` cannot render (see
    /// [`UNRENDERABLE`]).
    #[cfg(feature = "duckdb-1-5")]
    #[must_use]
    pub fn display_string(&self) -> Option<String> {
        if self.raw.is_null() || !self.renderable() {
            return None;
        }
        // SAFETY: self.raw is a valid duckdb_value per constructor contract.
        let c_str: *mut c_char = unsafe { duckdb_value_to_string(self.raw) };
        if c_str.is_null() {
            return None;
        }
        // SAFETY: c_str is a valid null-terminated string allocated by DuckDB.
        let result = unsafe { CStr::from_ptr(c_str) }
            .to_str()
            .ok()
            .filter(|text| complete_sql_quotes(text))
            .map(str::to_owned);
        // SAFETY: c_str was allocated by DuckDB and must be freed with duckdb_free.
        unsafe { duckdb_free(c_str.cast()) };
        result
    }

    /// Returns `true` when this value's SQL type is `SQLNULL`.
    ///
    /// This is **not** [`is_null`][Self::is_null], which reports whether the
    /// *handle* is null — a value that failed to construct, or one moved out
    /// with [`into_raw`][Self::into_raw]. A SQL `NULL` has a perfectly valid
    /// handle.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::value::Value;
    ///
    /// let v = Value::null_value();
    /// assert!(!v.is_null(), "the handle is fine");
    /// assert!(v.is_sql_null(), "the value is SQL NULL");
    /// ```
    #[must_use]
    pub fn is_sql_null(&self) -> bool {
        if self.raw.is_null() {
            return false;
        }
        // SAFETY: `self.raw` is a valid duckdb_value per the constructor contract.
        unsafe { libduckdb_sys::duckdb_is_null_value(self.raw) }
    }

    /// Returns the [`TypeId`][crate::types::TypeId] this value actually holds.
    ///
    /// The casting `as_*` accessors follow SQL's `TRY_CAST` — a `VARCHAR`
    /// `'42'` reads as `42` through [`as_i64`][Self::as_i64]. Check the type
    /// first when a value whose type you did not choose — a named parameter,
    /// a bound constant, a config option — must be of one particular type.
    ///
    /// Returns `None` for a null handle, and for a type id introduced by a
    /// newer `DuckDB` than this build of quack-rs knows.
    ///
    /// # Example
    ///
    /// ```rust,no_run
    /// use quack_rs::types::TypeId;
    /// use quack_rs::value::Value;
    ///
    /// # fn demo(value: &Value) -> Option<i64> {
    /// match value.type_id()? {
    ///     TypeId::BigInt | TypeId::Integer => value.as_i64(),
    ///     _ => None,
    /// }
    /// # }
    /// ```
    #[must_use]
    pub fn type_id(&self) -> Option<crate::types::TypeId> {
        if self.raw.is_null() {
            return None;
        }
        // SAFETY: `self.raw` is a valid duckdb_value per the constructor
        // contract. The returned logical type is owned by the value — duckdb.h
        // states "The type itself must not be destroyed" — so it is read
        // directly rather than wrapped in `LogicalType`, which frees on drop.
        let logical = unsafe { libduckdb_sys::duckdb_get_value_type(self.raw) };
        if logical.is_null() {
            return None;
        }
        // SAFETY: `logical` is non-null and valid for as long as `self` is.
        let raw_id = unsafe { libduckdb_sys::duckdb_get_type_id(logical) };
        crate::types::TypeId::try_from_duckdb_type(raw_id)
    }

    /// Returns `true` if the underlying **handle** is null — not whether the
    /// value is SQL `NULL`.
    ///
    /// A SQL `NULL` (for example a `NULL` passed to a table function's
    /// parameter) has a valid handle, so this returns `false` for it. To test
    /// for SQL `NULL`, use [`is_sql_null`][Self::is_sql_null].
    #[inline]
    #[must_use]
    pub const fn is_null(&self) -> bool {
        self.raw.is_null()
    }

    /// Returns the raw `duckdb_value` handle without consuming the `Value`.
    ///
    /// The `Value` still owns the handle and will destroy it on drop.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_value {
        self.raw
    }

    /// Consumes the `Value` and returns the raw `duckdb_value` handle.
    ///
    /// The caller takes ownership and is responsible for calling
    /// `duckdb_destroy_value` when done.
    #[inline]
    #[must_use]
    pub const fn into_raw(self) -> duckdb_value {
        let raw = self.raw;
        std::mem::forget(self);
        raw
    }
}

/// What [`Value::as_str`] reports for a value `DuckDB` cannot render.
///
/// That is a value holding a timestamp or time payload outside the range
/// `DuckDB` converts, a `DECIMAL` wider than its type, a `VARIANT`, a
/// `GEOMETRY` or a type quack-rs does not know, or an `ARRAY` / `UNION` that
/// could hold one, whose elements the C API gives no way to check first; or a
/// `BIT` whose bytes are malformed, which only the raw `duckdb_create_bit`
/// builds.
pub const UNRENDERABLE: &str = "Value cannot be rendered: it holds a timestamp or time payload \
     outside the range DuckDB converts, a DECIMAL wider than its type, a VARIANT, a GEOMETRY, a \
     malformed BIT or a type quack-rs does not know (or an ARRAY / UNION that could hold one, \
     which cannot be checked), and DuckDB's rendering would throw through the C API and abort \
     the process";

// DuckDB's ToSQLString encloses VARCHAR payloads in single quotes and
// doubles embedded quotes. Track both kinds of delimiters so an apostrophe
// in a quoted type identifier cannot close a string (or vice versa). Doubled
// delimiters toggle twice. This checks engine output, not arbitrary SQL.
#[cfg(feature = "duckdb-1-5")]
fn complete_sql_quotes(text: &str) -> bool {
    let mut quote = None;
    for byte in text.bytes() {
        match quote {
            Some(open) if byte == open => quote = None,
            None if matches!(byte, b'\'' | b'"') => quote = Some(byte),
            _ => {}
        }
    }
    quote.is_none()
}

impl Drop for Value {
    fn drop(&mut self) {
        if !self.raw.is_null() {
            // SAFETY: self.raw is a valid duckdb_value that we own.
            unsafe { duckdb_destroy_value(&raw mut self.raw) };
        }
    }
}

impl core::fmt::Debug for Value {
    /// Prints the value's type and, where `DuckDB` can render it, its contents.
    ///
    /// Like [`LogicalType`][crate::types::LogicalType]'s impl this calls into
    /// `DuckDB`, so it avoids every path that could panic while formatting.
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        if self.raw.is_null() {
            return f.write_str("Value(<null handle>)");
        }
        let mut out = f.debug_struct("Value");
        match self.type_id() {
            Some(type_id) => out.field("type", &type_id),
            None => out.field("type", &"<unknown>"),
        };
        #[cfg(feature = "duckdb-1-5")]
        if let Some(rendered) = self.display_string() {
            out.field("value", &rendered);
        }
        out.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "duckdb-1-5")]
    #[test]
    fn truncated_literals_are_detected_after_escaped_delimiters() {
        for complete in [
            "''",
            "'a''b'",
            "['a', 'b']",
            "chr(0)",
            r#"NULL::STRUCT("a'b" INT)"#,
            r#"'a"b'"#,
        ] {
            assert!(super::complete_sql_quotes(complete), "{complete}");
        }
        for prefix in ["'", "'a''", "['a', 'b", r#"NULL::STRUCT("a'b"#] {
            assert!(!super::complete_sql_quotes(prefix), "{prefix}");
        }
    }

    #[test]
    fn null_value_is_null() {
        let val = unsafe { Value::from_raw(std::ptr::null_mut()) };
        assert!(val.is_null());
    }

    #[test]
    fn null_value_as_str_returns_error() {
        let val = unsafe { Value::from_raw(std::ptr::null_mut()) };
        assert!(val.as_str().is_err());
    }

    #[test]
    fn into_raw_prevents_double_free() {
        let val = unsafe { Value::from_raw(std::ptr::null_mut()) };
        let raw = val.into_raw();
        assert!(raw.is_null());
        // No double-free: Value was forgotten via into_raw.
    }

    #[test]
    fn size_of_value() {
        assert_eq!(std::mem::size_of::<Value>(), std::mem::size_of::<usize>());
    }
}
