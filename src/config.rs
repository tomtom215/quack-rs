// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! RAII wrapper for `DuckDB` database configuration.
//!
//! [`DbConfig`] wraps `duckdb_config` and provides a builder-style API for
//! setting configuration options before opening a `DuckDB` database.
//!
//! Extension authors typically receive an already-opened connection and do not
//! need to open databases themselves.  `DbConfig` is useful when an extension
//! needs to open a **secondary** `DuckDB` database from within its callbacks —
//! for example, a virtual table that reads from another `.duckdb` file.
//!
//! # Example
//!
//! ```rust,no_run
//! use quack_rs::config::DbConfig;
//!
//! // fn open_secondary() -> Result<(), quack_rs::error::ExtensionError> {
//! //     let config = DbConfig::new()?
//! //         .set("access_mode", "READ_ONLY")?
//! //         .set("threads", "4")?;
//! //     // Pass config.as_raw() to duckdb_open_ext(...)
//! //     Ok(())
//! // }
//! ```
//!
//! # Available configuration flags
//!
//! Use [`DbConfig::flag_count`] and [`DbConfig::get_flag`] to enumerate all
//! supported option names and their descriptions at runtime.

use std::ffi::{CStr, CString};

use libduckdb_sys::{
    duckdb_config, duckdb_config_count, duckdb_create_config, duckdb_destroy_config,
    duckdb_get_config_flag, duckdb_set_config, DuckDBSuccess,
};

use crate::error::ExtensionError;

/// RAII wrapper for a `duckdb_config` handle.
///
/// Configuration options are set via [`set`][DbConfig::set] and consumed by
/// passing [`as_raw`][DbConfig::as_raw] to `duckdb_open_ext`.
/// The handle is destroyed automatically when [`DbConfig`] is dropped.
#[must_use]
pub struct DbConfig {
    config: duckdb_config,
}

impl DbConfig {
    /// Creates a new, empty `DuckDB` configuration object.
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if `DuckDB` fails to allocate the config
    /// (which is extremely rare in practice).
    pub fn new() -> Result<Self, ExtensionError> {
        let mut config: duckdb_config = std::ptr::null_mut();
        // SAFETY: out_config is a valid pointer to a null duckdb_config.
        let state = unsafe { duckdb_create_config(&raw mut config) };
        if state == DuckDBSuccess && !config.is_null() {
            Ok(Self { config })
        } else {
            if !config.is_null() {
                // SAFETY: duckdb.h requires destroying the config even if creation fails
                // with a non-null handle (`ACID-I5`).
                unsafe { duckdb_destroy_config(&raw mut config) };
            }
            Err(ExtensionError::new("duckdb_create_config failed"))
        }
    }

    /// Sets a single configuration option.
    ///
    /// Common options include `"access_mode"` (`"READ_ONLY"` / `"READ_WRITE"`),
    /// `"threads"` (number of CPU threads), and `"memory_limit"` (e.g. `"1GB"`).
    /// Use [`DbConfig::flag_count`] / [`DbConfig::get_flag`] to enumerate all
    /// available options at runtime.
    ///
    /// # Unknown option names are accepted here
    ///
    /// `duckdb_set_config` does **not** reject a name it does not know: it
    /// stores it among the config's unrecognised options (an extension loaded
    /// later may define it), and the database open that uses this config is
    /// what fails, with `unrecognized configuration parameter`. Check a name
    /// against [`flag_count`][Self::flag_count] / [`get_flag`][Self::get_flag]
    /// first if you need to catch a typo at this point.
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if `name` or `value` contain interior null bytes,
    /// or if `DuckDB` rejects the value for an option it recognises (for
    /// example a non-numeric `"threads"`).
    pub fn set(self, name: &str, value: &str) -> Result<Self, ExtensionError> {
        let c_name = CString::new(name).map_err(|_| {
            ExtensionError::new(format!("config name '{name}' contains a null byte"))
        })?;
        // Redact `value` in error messages so credentials / tokens passed via
        // configuration options are never echoed into logs (`SEC-04`).
        let c_value = CString::new(value).map_err(|_| {
            ExtensionError::new(format!(
                "config value for option '{name}' contains a null byte"
            ))
        })?;
        // SAFETY: self.config is a valid handle; c_name and c_value are NUL-terminated.
        let state = unsafe { duckdb_set_config(self.config, c_name.as_ptr(), c_value.as_ptr()) };
        if state == DuckDBSuccess {
            Ok(self)
        } else {
            Err(ExtensionError::new(format!(
                "duckdb_set_config failed for option '{name}' (value redacted)"
            )))
        }
    }

    /// Returns the total number of available configuration flags.
    ///
    /// Use this together with [`get_flag`][DbConfig::get_flag] to enumerate all
    /// configuration options that `DuckDB` accepts.
    #[must_use]
    pub fn flag_count() -> usize {
        // SAFETY: pure read of a DuckDB global table; no state required.
        unsafe { duckdb_config_count() }
    }

    /// Returns the name and the second string `DuckDB` reports for the
    /// configuration flag at `index`.
    ///
    /// For a core option or one of its aliases the second string is the
    /// option's description. For a setting that belongs to an extension
    /// (`s3_region`, …) it is **the extension's name** (`"httpfs"`): the third
    /// branch of `duckdb_get_config_flag` reports `entry->extension` there,
    /// not a description.
    ///
    /// `index` must be less than [`flag_count()`][DbConfig::flag_count].
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if `index` is out of range or `DuckDB` fails
    /// to retrieve the flag information.
    pub fn get_flag(index: usize) -> Result<(String, String), ExtensionError> {
        let mut name_ptr: *const std::os::raw::c_char = std::ptr::null();
        let mut desc_ptr: *const std::os::raw::c_char = std::ptr::null();

        // SAFETY: out-pointers are valid stack locations; DuckDB sets them to
        // pointers into its own static tables (no allocation, no free needed).
        let state = unsafe { duckdb_get_config_flag(index, &raw mut name_ptr, &raw mut desc_ptr) };

        if state != DuckDBSuccess || name_ptr.is_null() || desc_ptr.is_null() {
            return Err(ExtensionError::new(format!(
                "duckdb_get_config_flag({index}) failed"
            )));
        }

        // SAFETY: DuckDB sets these pointers to valid non-null NUL-terminated
        // strings when the call succeeds (null checked above).
        let name = unsafe { CStr::from_ptr(name_ptr) }
            .to_string_lossy()
            .into_owned();
        // SAFETY: DuckDB returned this non-null pointer for an in-range flag
        // index, and it points at a NUL-terminated string DuckDB owns.
        let desc = unsafe { CStr::from_ptr(desc_ptr) }
            .to_string_lossy()
            .into_owned();

        Ok((name, desc))
    }

    /// Returns the underlying `duckdb_config` handle.
    ///
    /// Pass this to `duckdb_open_ext` to open a database with these settings.
    ///
    /// The handle remains owned by `DbConfig`; do **not** call
    /// `duckdb_destroy_config` on the returned value.
    #[must_use]
    #[inline]
    pub const fn as_raw(&self) -> duckdb_config {
        self.config
    }
}

impl Drop for DbConfig {
    fn drop(&mut self) {
        if !self.config.is_null() {
            // SAFETY: self.config is a valid handle allocated by duckdb_create_config.
            unsafe {
                duckdb_destroy_config(&raw mut self.config);
            }
        }
    }
}

// Note: DbConfig calls real DuckDB C API functions (duckdb_create_config,
// duckdb_set_config, duckdb_config_count, etc.) which are only available when
// the loadable-extension dispatch table has been populated — i.e. inside a
// loaded extension or after `InMemoryDb::open()`. Direct unit tests are not
// possible without that initialization (Pitfall P9). Verify DbConfig via E2E
// SQLLogicTests in your extension's test suite.

crate::debug_repr::impl_handle_debug!(DbConfig.config);
