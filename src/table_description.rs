// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Table description metadata.
//!
//! Allows querying a table's structure — column names, whether a column has a
//! `DEFAULT`, and (with `duckdb-1-5`) the column count and types — at runtime
//! from within an extension. Useful for replacement scans, table functions, and
//! copy functions that need to inspect existing tables before deciding what to
//! do.
//!
//! # Feature flags
//!
//! Creating and naming columns needs no feature flag: `duckdb_table_description_*`
//! has been in the frozen stable prefix of the extension API (slots 292–297)
//! since v1.2.0. Two accessors are `DuckDB` 1.5.0 additions living in the
//! unstable region and are gated on `duckdb-1-5`: `column_count` and
//! `column_type`. They are not linked here because the links would not resolve
//! when the feature is off, which is exactly when a reader most wants to know
//! they exist.
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::table_description::TableDescription;
//!
//! // From within a function callback with a valid connection:
//! // let desc = unsafe { TableDescription::create(con, "main", "my_table")? };
//! // let first = desc.column_name(0);
//! ```

use std::ffi::{CStr, CString};

use libduckdb_sys::{
    duckdb_column_has_default, duckdb_connection, duckdb_table_description,
    duckdb_table_description_create, duckdb_table_description_create_ext,
    duckdb_table_description_destroy, duckdb_table_description_error,
    duckdb_table_description_get_column_name, idx_t, DuckDBSuccess,
};
#[cfg(feature = "duckdb-1-5")]
use libduckdb_sys::{
    duckdb_table_description_get_column_count, duckdb_table_description_get_column_type,
};

use crate::error::ExtensionError;
#[cfg(feature = "duckdb-1-5")]
use crate::types::LogicalType;

/// RAII wrapper for a `duckdb_table_description`.
///
/// Provides metadata about a table's columns. Automatically destroyed on drop.
pub struct TableDescription {
    desc: duckdb_table_description,
}

impl TableDescription {
    /// Creates a table description for the given schema and table.
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if the table does not exist or cannot be described.
    ///
    /// # Safety
    ///
    /// `con` must be a valid, open `duckdb_connection`.
    pub unsafe fn create(
        con: duckdb_connection,
        schema: &str,
        table: &str,
    ) -> Result<Self, ExtensionError> {
        let c_schema = CString::new(schema)
            .map_err(|_| ExtensionError::new("schema name contains null byte"))?;
        let c_table = CString::new(table)
            .map_err(|_| ExtensionError::new("table name contains null byte"))?;

        let mut desc: duckdb_table_description = core::ptr::null_mut();
        // SAFETY: con is valid per caller's contract.
        let rc = unsafe {
            duckdb_table_description_create(con, c_schema.as_ptr(), c_table.as_ptr(), &raw mut desc)
        };

        // SAFETY: `desc` is whatever DuckDB wrote; the helper takes ownership
        // from here, including destroying it on the error path.
        unsafe { Self::from_create_result(rc, desc, schema, table) }
    }

    /// Turns a `duckdb_table_description_create*` outcome into a `Result`.
    ///
    /// `duckdb.h` requires `duckdb_table_description_destroy` to be called on
    /// the result "even if the function returns `DuckDBError`", so the failure
    /// path must destroy the handle rather than simply dropping it — and it
    /// must read the error message first, because destroying frees it.
    ///
    /// # Safety
    ///
    /// `desc` must be the out-parameter of a `duckdb_table_description_create*`
    /// call that returned `rc`, and must not be used by the caller afterwards.
    unsafe fn from_create_result(
        rc: libduckdb_sys::duckdb_state,
        mut desc: duckdb_table_description,
        schema: &str,
        table: &str,
    ) -> Result<Self, ExtensionError> {
        if rc == DuckDBSuccess && !desc.is_null() {
            return Ok(Self { desc });
        }
        let mut message = format!("failed to describe table '{schema}.{table}'");
        if !desc.is_null() {
            // SAFETY: desc is non-null and was produced by a create call.
            let err_ptr = unsafe { duckdb_table_description_error(desc) };
            if !err_ptr.is_null() {
                // SAFETY: err_ptr is a NUL-terminated string owned by the
                // description; it stays valid until the destroy below.
                let detail = unsafe { CStr::from_ptr(err_ptr) }
                    .to_str()
                    .unwrap_or("unknown error");
                message.push_str(": ");
                message.push_str(detail);
            }
            // SAFETY: desc is a non-null handle we own and have not returned.
            unsafe { duckdb_table_description_destroy(&raw mut desc) };
        }
        Err(ExtensionError::new(message))
    }

    /// Creates a table description, fully qualified by optional `catalog` and
    /// `schema`.
    ///
    /// `None` means "the default", matching `duckdb_table_description_create_ext`.
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if any name contains an interior NUL byte, or
    /// if the table does not exist or cannot be described.
    ///
    /// # Safety
    ///
    /// `con` must be a valid, open `duckdb_connection`.
    pub unsafe fn with_catalog(
        con: duckdb_connection,
        catalog: Option<&str>,
        schema: Option<&str>,
        table: &str,
    ) -> Result<Self, ExtensionError> {
        fn to_c(label: &str, value: Option<&str>) -> Result<Option<CString>, ExtensionError> {
            value
                .map(|v| {
                    CString::new(v)
                        .map_err(|_| ExtensionError::new(format!("{label} contains null byte")))
                })
                .transpose()
        }
        let c_catalog = to_c("catalog name", catalog)?;
        let c_schema = to_c("schema name", schema)?;
        let c_table = CString::new(table)
            .map_err(|_| ExtensionError::new("table name contains null byte"))?;
        let ptr = |c: &Option<CString>| c.as_ref().map_or(core::ptr::null(), |v| v.as_ptr());

        let mut desc: duckdb_table_description = core::ptr::null_mut();
        // SAFETY: con is valid per caller's contract; each pointer is either
        // null (meaning "default") or a NUL-terminated string alive for the call.
        let rc = unsafe {
            duckdb_table_description_create_ext(
                con,
                ptr(&c_catalog),
                ptr(&c_schema),
                c_table.as_ptr(),
                &raw mut desc,
            )
        };
        // SAFETY: `desc` is whatever DuckDB wrote; the helper takes it from here,
        // including destroying it on the error path as duckdb.h requires.
        unsafe { Self::from_create_result(rc, desc, schema.unwrap_or("<default>"), table) }
    }

    /// Returns the number of columns in the table.
    #[cfg(feature = "duckdb-1-5")]
    #[must_use]
    pub fn column_count(&self) -> idx_t {
        // SAFETY: self.desc is valid.
        unsafe { duckdb_table_description_get_column_count(self.desc) }
    }

    /// Whether `index` may be passed to `DuckDB`, which bounds-checks every
    /// index but one: from 1.5.0 the column accessors convert it to an
    /// `optional_idx`, whose constructor throws for `idx_t::MAX`
    /// (`optional_idx.hpp`) outside any `try` (`table_description-c.cpp`),
    /// which aborts the process. That value names no column in any release.
    const fn in_range(index: idx_t) -> bool {
        index != idx_t::MAX
    }

    /// Returns the name of the column at the given index.
    ///
    /// Returns `None` if the index is out of bounds or the name is not valid UTF-8.
    #[must_use]
    pub fn column_name(&self, index: idx_t) -> Option<String> {
        if !Self::in_range(index) {
            return None;
        }
        // SAFETY: self.desc is valid. `DuckDB` returns a newly allocated string.
        let ptr = unsafe { duckdb_table_description_get_column_name(self.desc, index) };
        if ptr.is_null() {
            return None;
        }
        // SAFETY: ptr is a valid null-terminated string allocated by `DuckDB`.
        let result = unsafe { CStr::from_ptr(ptr) }
            .to_str()
            .ok()
            .map(String::from);
        // SAFETY: `duckdb_table_description_get_column_name` returns a `char *`
        // DuckDB allocated (`malloc` + `memcpy`), so this owns it and must free
        // it. Contrast `duckdb_table_description_error`, which returns a
        // borrowed `const char *` and must not be freed — see LESSONS.md P11.
        unsafe {
            libduckdb_sys::duckdb_free(ptr.cast::<core::ffi::c_void>());
        }
        result
    }

    /// Returns the logical type of the column at the given index.
    ///
    /// Returns `None` if the index is out of bounds. The returned [`LogicalType`]
    /// is RAII-managed and will be destroyed automatically on drop.
    #[cfg(feature = "duckdb-1-5")]
    #[must_use]
    pub fn column_type(&self, index: idx_t) -> Option<LogicalType> {
        if !Self::in_range(index) {
            return None;
        }
        // SAFETY: self.desc is valid.
        let lt = unsafe { duckdb_table_description_get_column_type(self.desc, index) };
        if lt.is_null() {
            None
        } else {
            // SAFETY: lt is a freshly created handle from duckdb_table_description_get_column_type.
            Some(unsafe { LogicalType::from_raw(lt) })
        }
    }

    /// Returns whether the column at `index` has a `DEFAULT` value.
    ///
    /// Returns `None` if the index is out of bounds.
    ///
    /// This does **not** say whether
    /// [`Appender::append_default`][crate::appender::Appender::append_default]
    /// will succeed. A column with no `DEFAULT` (`false` here) appends `NULL`
    /// without error, while a column whose `DEFAULT` is not a constant —
    /// `nextval('seq')`, `random()` — reports `true` here and makes
    /// `append_default` fail, because the appender can only use defaults it
    /// can evaluate once, up front.
    #[must_use]
    pub fn column_has_default(&self, index: idx_t) -> Option<bool> {
        if !Self::in_range(index) {
            return None;
        }
        let mut out = false;
        // SAFETY: self.desc is valid and `index` is in range.
        let state = unsafe { duckdb_column_has_default(self.desc, index, &raw mut out) };
        if state == DuckDBSuccess {
            Some(out)
        } else {
            None
        }
    }

    /// Returns the raw `duckdb_table_description` handle without consuming the
    /// wrapper. The wrapper retains ownership and destroys it on drop.
    #[inline]
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_table_description {
        self.desc
    }
}

impl Drop for TableDescription {
    fn drop(&mut self) {
        if !self.desc.is_null() {
            // SAFETY: self.desc is a non-null handle obtained from
            // duckdb_table_description_create.
            unsafe {
                duckdb_table_description_destroy(&raw mut self.desc);
            }
        }
    }
}

crate::debug_repr::impl_handle_debug!(TableDescription.desc);

#[cfg(test)]
mod index_tests {
    use super::*;

    #[test]
    fn only_the_index_duckdb_throws_on_is_refused() {
        assert!(!TableDescription::in_range(idx_t::MAX));
        for index in [0, 1, 1 << 40, idx_t::MAX - 1] {
            assert!(TableDescription::in_range(index), "{index}");
        }
    }
}
