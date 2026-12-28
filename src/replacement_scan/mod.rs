// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Builder for registering `DuckDB` replacement scans.
//!
//! Replacement scans enable the `SELECT * FROM 'my_file.xyz'` pattern.
//! When `DuckDB` encounters an unrecognized table reference (including a string
//! literal like `'data.parquet'`), it calls all registered replacement scan
//! callbacks in registration order, giving each a chance to redirect the scan
//! to a known table function.
//!
//! # How replacement scans work
//!
//! ```text
//! SELECT * FROM 'data.myformat'
//!   ↓
//! `DuckDB` does not know 'data.myformat' as a table
//!   ↓
//! Calls each registered replacement scan callback with:
//!   - info: duckdb_replacement_scan_info   (use to redirect or error)
//!   - table_name: *const c_char            (the unrecognized identifier, e.g. "data.myformat")
//!   - data: *mut c_void                    (your extra_data, if any)
//!   ↓
//! Callback either:
//!   - Redirects: duckdb_replacement_scan_set_function_name + add_parameter
//!   - Ignores: returns without calling any scan API (`DuckDB` tries the next callback)
//!   - Errors: duckdb_replacement_scan_set_error
//! ```
//!
//! # The callback sees only the table name
//!
//! `table_name` is the last part of the reference, with any catalog or schema
//! stripped: `SELECT * FROM nosuchschema."s.xyz"` and
//! `SELECT * FROM memory.main."s.xyz"` both reach the callback as `s.xyz`,
//! and a redirect answers either. A callback that must honour a schema cannot
//! tell it from here.
//!
//! # Example: Route all `.xyz` files to a custom table function
//!
//! ```rust,no_run
//! use quack_rs::replacement_scan::{ReplacementScanBuilder, ReplacementScanInfo};
//! use libduckdb_sys::duckdb_replacement_scan_info;
//! use std::os::raw::c_char;
//!
//! unsafe extern "C" fn my_scan(
//!     info: duckdb_replacement_scan_info,
//!     table_name: *const c_char,
//!     _data: *mut std::os::raw::c_void,
//! ) {
//!     let name = unsafe { std::ffi::CStr::from_ptr(table_name).to_string_lossy() };
//!     if !name.ends_with(".xyz") {
//!         return; // not ours — let `DuckDB` try other callbacks
//!     }
//!     // Redirect to our table function and pass the filename as a parameter.
//!     unsafe {
//!         ReplacementScanInfo::new(info)
//!             .set_function("read_xyz")
//!             .add_varchar_parameter(name.as_ref());
//!     }
//! }
//!
//! // fn register(db: libduckdb_sys::duckdb_database) {
//! //     unsafe { ReplacementScanBuilder::register(db, my_scan, std::ptr::null_mut(), None); }
//! // }
//! ```

use std::ffi::CString;
use std::os::raw::{c_char, c_void};

use crate::table::cstr::str_to_cstring;

use libduckdb_sys::{
    duckdb_add_replacement_scan, duckdb_create_varchar_length, duckdb_database,
    duckdb_delete_callback_t, duckdb_destroy_value, duckdb_replacement_scan_add_parameter,
    duckdb_replacement_scan_info, duckdb_replacement_scan_set_error,
    duckdb_replacement_scan_set_function_name, duckdb_value,
};

/// The replacement scan callback signature.
///
/// - `info` — use to redirect the scan or report an error.
/// - `table_name` — the unrecognized table identifier from the query.
/// - `data` — your `extra_data` pointer, if any.
pub type ReplacementScanFn = unsafe extern "C" fn(
    info: duckdb_replacement_scan_info,
    table_name: *const c_char,
    data: *mut c_void,
);

/// Ergonomic wrapper around `duckdb_replacement_scan_info`.
///
/// Provides safe methods for the common replacement scan operations.
pub struct ReplacementScanInfo {
    info: duckdb_replacement_scan_info,
}

impl ReplacementScanInfo {
    /// Wraps a raw `duckdb_replacement_scan_info`.
    ///
    /// # Safety
    ///
    /// `info` must be a valid `duckdb_replacement_scan_info` provided by `DuckDB`.
    #[inline]
    #[must_use]
    pub const unsafe fn new(info: duckdb_replacement_scan_info) -> Self {
        Self { info }
    }

    /// Redirects this scan to the named table function.
    ///
    /// Call this first to name the table function that will handle the scan,
    /// then use `add_varchar_parameter` or `add_parameter_raw` to pass arguments.
    ///
    /// If `function_name` contains an interior null byte it is truncated at that point.
    pub fn set_function(&self, function_name: &str) -> &Self {
        let c_name = str_to_cstring(function_name);
        // SAFETY: self.info is valid per constructor's contract.
        unsafe {
            duckdb_replacement_scan_set_function_name(self.info, c_name.as_ptr());
        }
        self
    }

    /// Adds a VARCHAR string parameter to the redirected function call.
    ///
    /// This is the most common use case: passing the original file path/name
    /// to the underlying table function.
    ///
    /// If `value` exceeds [`crate::vector::string::MAX_STRING_LEN`] or
    /// `duckdb_create_varchar_length` returns null, this method records the
    /// error via [`set_error`][Self::set_error] instead of passing a null
    /// `duckdb_value` to `DuckDB`. Use
    /// [`try_add_varchar_parameter`][Self::try_add_varchar_parameter] to handle
    /// errors explicitly.
    pub fn add_varchar_parameter(&self, value: &str) -> &Self {
        if let Err(err) = self.try_add_varchar_parameter(value) {
            self.set_error(err.as_str());
        }
        self
    }

    /// Fallible version of [`add_varchar_parameter`][Self::add_varchar_parameter].
    ///
    /// # Errors
    ///
    /// Returns [`crate::error::ExtensionError`] if `value.len()` exceeds
    /// [`crate::vector::string::MAX_STRING_LEN`] or if
    /// `duckdb_create_varchar_length` returns null.
    pub fn try_add_varchar_parameter(
        &self,
        value: &str,
    ) -> Result<&Self, crate::error::ExtensionError> {
        crate::vector::string::check_string_len(value.len())?;
        // SAFETY: creates a DuckDB VARCHAR value with verified length <= u32::MAX.
        let duckdb_val = unsafe {
            duckdb_create_varchar_length(
                value.as_ptr().cast::<std::os::raw::c_char>(),
                value.len() as u64,
            )
        };
        if duckdb_val.is_null() {
            return Err(crate::error::ExtensionError::new(
                "duckdb_create_varchar_length returned null",
            ));
        }
        // SAFETY: self.info is valid; duckdb_val is non-null and newly created.
        unsafe {
            duckdb_replacement_scan_add_parameter(self.info, duckdb_val);
        }
        let mut val = duckdb_val;
        // SAFETY: `val` is the value created above; DuckDB copied it when the
        // parameter was added, so destroying it here is correct and it is not
        // used afterwards.
        unsafe {
            duckdb_destroy_value(&raw mut val);
        }
        Ok(self)
    }

    /// Adds a raw `duckdb_value` parameter to the redirected function call.
    ///
    /// Use this when you need to pass non-VARCHAR parameters (INTEGER, BIGINT,
    /// BOOLEAN, etc.) that aren't covered by [`add_varchar_parameter`][Self::add_varchar_parameter].
    ///
    /// `DuckDB` copies the value; the caller still owns `value` and must destroy
    /// it after this call.
    ///
    /// # Safety
    ///
    /// `value` must be a valid `duckdb_value` created via a `duckdb_create_*` function.
    pub unsafe fn add_parameter_raw(&self, value: duckdb_value) -> &Self {
        // SAFETY: self.info is valid; value is a valid duckdb_value per caller's contract.
        unsafe {
            duckdb_replacement_scan_add_parameter(self.info, value);
        }
        self
    }

    /// Adds a BIGINT (i64) parameter to the redirected function call.
    ///
    /// Convenience method that creates a `DuckDB` BIGINT value, adds it as a
    /// parameter, and destroys the temporary value.
    pub fn add_i64_parameter(&self, value: i64) -> &Self {
        // SAFETY: creates a DuckDB BIGINT value.
        let duckdb_val = unsafe { libduckdb_sys::duckdb_create_int64(value) };
        if duckdb_val.is_null() {
            self.set_error("duckdb_create_int64 returned null");
            return self;
        }
        // SAFETY: `self.info` is the handle DuckDB passed to the callback, and
        // `duckdb_val` is non-null and newly created.
        unsafe {
            duckdb_replacement_scan_add_parameter(self.info, duckdb_val);
        }
        let mut val = duckdb_val;
        // SAFETY: `val` is that same value; DuckDB copied it when the parameter
        // was added, so destroying it here is correct and it is not used
        // afterwards.
        unsafe {
            duckdb_destroy_value(&raw mut val);
        }
        self
    }

    /// Adds a BOOLEAN parameter to the redirected function call.
    ///
    /// Convenience method that creates a `DuckDB` BOOLEAN value, adds it as a
    /// parameter, and destroys the temporary value.
    pub fn add_bool_parameter(&self, value: bool) -> &Self {
        // SAFETY: creates a DuckDB BOOLEAN value.
        let duckdb_val = unsafe { libduckdb_sys::duckdb_create_bool(value) };
        if duckdb_val.is_null() {
            self.set_error("duckdb_create_bool returned null");
            return self;
        }
        // SAFETY: `self.info` is the handle DuckDB passed to the callback, and
        // `duckdb_val` is non-null and newly created.
        unsafe {
            duckdb_replacement_scan_add_parameter(self.info, duckdb_val);
        }
        let mut val = duckdb_val;
        // SAFETY: `val` is that same value; DuckDB copied it when the parameter
        // was added, so destroying it here is correct and it is not used
        // afterwards.
        unsafe {
            duckdb_destroy_value(&raw mut val);
        }
        self
    }

    /// Reports an error, causing `DuckDB` to abort this replacement scan attempt.
    ///
    /// An interior null byte in `message` is replaced by `?`.
    ///
    /// `DuckDB` only raises the error when the stored message is non-empty, so
    /// an empty message would be silently ignored and the query would fall through
    /// to "table does not exist". It is replaced with
    /// [`EMPTY_ERROR_PLACEHOLDER`][Self::EMPTY_ERROR_PLACEHOLDER] instead.
    #[cfg_attr(test, mutants::skip)] // FFI call requires DuckDB runtime; `error_cstring` is unit-tested
    pub fn set_error(&self, message: &str) {
        let c_msg = error_cstring(message);
        // SAFETY: self.info is valid.
        unsafe {
            duckdb_replacement_scan_set_error(self.info, c_msg.as_ptr());
        }
    }

    /// Returns the raw `duckdb_replacement_scan_info` handle.
    #[must_use]
    #[inline]
    pub const fn as_raw(&self) -> duckdb_replacement_scan_info {
        self.info
    }

    /// The message [`set_error`][Self::set_error] reports in place of an empty
    /// one.
    pub const EMPTY_ERROR_PLACEHOLDER: &'static str =
        "replacement scan reported an error without a message";
}

/// Converts an error message for `duckdb_replacement_scan_set_error`, never
/// producing an empty string (which `DuckDB` treats as "no error").
fn error_cstring(message: &str) -> CString {
    crate::table::cstr::error_cstring(message, ReplacementScanInfo::EMPTY_ERROR_PLACEHOLDER)
}

/// Builder / registration helper for `DuckDB` replacement scans.
///
/// Unlike other builders in quack-rs, registration is a single static call
/// because the replacement scan API takes a raw function pointer and optional
/// extra data directly — there is no handle to configure step-by-step.
#[derive(Debug)]
pub struct ReplacementScanBuilder;

impl ReplacementScanBuilder {
    /// Registers a replacement scan callback on the given database.
    ///
    /// # Arguments
    ///
    /// - `db` — a valid `duckdb_database`. Obtain this via
    ///   `access.get_database(info)` in the extension entry point.
    /// - `callback` — your replacement scan function.
    /// - `extra_data` — user data passed as the third argument to `callback`.
    ///   Pass `std::ptr::null_mut()` if you need no extra data.
    /// - `delete_callback` — called by `DuckDB` with `extra_data` when the
    ///   replacement scan is removed (e.g., database closed). Pass `None` if
    ///   `extra_data` needs no special cleanup. Unlike `DuckDB`'s other
    ///   destructor slots, it is called even when `extra_data` is null.
    ///
    /// # Safety
    ///
    /// - `db` must be a valid, open `duckdb_database`.
    /// - `extra_data` must remain valid until `delete_callback` is called
    ///   (or until the database is closed if `delete_callback` is `None`).
    /// - `delete_callback`, if set, must accept a null argument when
    ///   `extra_data` is null.
    /// - `extra_data` must be safe to share between threads: `DuckDB` passes it
    ///   to `callback` from any connection's thread, concurrently, and calls
    ///   `delete_callback` from whichever thread closes the database. Treat it
    ///   as `&T` where `T: Send + Sync`.
    pub unsafe fn register(
        db: duckdb_database,
        callback: ReplacementScanFn,
        extra_data: *mut c_void,
        delete_callback: duckdb_delete_callback_t,
    ) {
        // SAFETY: db is valid per caller; callback is a valid extern "C" fn.
        unsafe {
            duckdb_add_replacement_scan(db, Some(callback), extra_data, delete_callback);
        }
    }

    /// Registers a replacement scan with owned extra data.
    ///
    /// Boxes `data` and registers a drop destructor automatically.
    /// This is the safe, ergonomic way to attach Rust data to a replacement scan.
    ///
    /// `T` must be `Send + Sync`: the data lives in the database-wide
    /// configuration, is handed (as `&T` behind the `data` pointer) to the
    /// callback on whichever connection's thread is binding a query — possibly
    /// several at once — and is dropped on whichever thread closes the
    /// database.
    ///
    /// # Safety
    ///
    /// `db` must be a valid, open `duckdb_database`.
    pub unsafe fn register_with_data<T: Send + Sync + 'static>(
        db: duckdb_database,
        callback: ReplacementScanFn,
        data: T,
    ) {
        // Define the destructor before any statement so clippy is satisfied.
        //
        // PITFALL L3: `T::drop` is arbitrary user code and `DuckDB` calls this
        // through an `extern "C"` pointer with no error channel, where an
        // unwind is a process abort. Contain it.
        /// Drops the boxed `T` `DuckDB` hands back when it removes the scan.
        ///
        /// # Safety
        ///
        /// `ptr` must be null or the `Box<T>` pointer registered with it, not
        /// yet freed (`DuckDB` calls this once, with the registered pointer).
        unsafe extern "C" fn drop_box<T>(ptr: *mut c_void) {
            if !ptr.is_null() {
                // SAFETY: `ptr` came from `Box::into_raw` just below.
                drop(crate::callback::catch_ffi_panic(|| unsafe {
                    drop(Box::from_raw(ptr.cast::<T>()));
                }));
            }
        }

        let raw = Box::into_raw(Box::new(data)).cast::<c_void>();

        // SAFETY: db is valid; raw is a heap allocation; drop_box is a valid destructor.
        unsafe {
            duckdb_add_replacement_scan(db, Some(callback), raw, Some(drop_box::<T>));
        }
    }
}

crate::debug_repr::impl_handle_debug!(ReplacementScanInfo.info);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacement_scan_info_round_trips_its_handle() {
        let raw = std::ptr::NonNull::<u8>::dangling().as_ptr().cast();
        // SAFETY: the handle is only stored and read back, never passed to DuckDB.
        let info = unsafe { ReplacementScanInfo::new(raw) };
        assert_eq!(info.as_raw(), raw);
    }

    /// `DuckDB` ignores an empty replacement-scan error, so an empty message —
    /// must be replaced; a NUL inside a message is kept as `?`.
    #[test]
    fn error_cstring_is_never_empty() {
        let placeholder = ReplacementScanInfo::EMPTY_ERROR_PLACEHOLDER;
        assert_eq!(super::error_cstring("").to_str().unwrap(), placeholder);
        assert_eq!(
            super::error_cstring("\0hidden").to_str().unwrap(),
            "?hidden"
        );
        assert_eq!(super::error_cstring("boom").to_str().unwrap(), "boom");
    }
}
