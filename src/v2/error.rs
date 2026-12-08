// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Error handling for `DuckDB` C API v2 (`DUCKDB_V2_ERROR` + `ErrorInfo`).

use std::fmt;

use libduckdb_sys::v2::{
    duckdb_v2_error_info_destroy, duckdb_v2_error_info_get_code, duckdb_v2_error_info_get_raw_text,
    duckdb_v2_error_info_get_text, duckdb_v2_error_info_handle, duckdb_v2_error_info_set_code,
    duckdb_v2_error_info_set_text, duckdb_v2_str, DUCKDB_V2_ERROR,
};

use super::str::{v2_str_from_rust, v2_str_to_string};
use crate::error::ExtensionError;

/// Structured error returned by `DuckDB` C API v2 wrappers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct V2Error {
    /// Numeric `DUCKDB_V2_ERROR` status code.
    pub code: DUCKDB_V2_ERROR,
    /// Human-readable error message (or fallback diagnostic if `DuckDB` gave
    /// no text).
    pub message: String,
}

impl V2Error {
    /// Creates a new [`V2Error`] with the given `DUCKDB_V2_ERROR` code and
    /// message.
    #[must_use]
    pub fn new(code: DUCKDB_V2_ERROR, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    /// Creates a generic API error (`DUCKDB_V2_ERROR_API`) with `message`.
    #[must_use]
    pub fn api(message: impl Into<String>) -> Self {
        Self::new(DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API, message)
    }
}

impl fmt::Display for V2Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.message.is_empty() {
            write!(
                f,
                "DuckDB v2 error ({:?}, code {})",
                self.code, self.code as i64
            )
        } else {
            f.write_str(&self.message)
        }
    }
}

impl std::error::Error for V2Error {}

impl From<ExtensionError> for V2Error {
    fn from(err: ExtensionError) -> Self {
        Self::api(err.to_string())
    }
}

impl From<String> for V2Error {
    fn from(message: String) -> Self {
        Self::api(message)
    }
}

impl From<&str> for V2Error {
    fn from(message: &str) -> Self {
        Self::api(message)
    }
}

/// RAII wrapper for an owned `duckdb_v2_error_info_handle` returned by a failed
/// C API v2 call.
///
/// Calls `duckdb_v2_error_info_destroy` on drop. Do **not** wrap `DuckDB`'s
/// borrowed entry-point `*input.err` slot in `ErrorInfo` — `DuckDB` owns that
/// slot and destroys it itself; use [`write_load_error`] to populate it.
#[must_use]
pub struct ErrorInfo {
    handle: duckdb_v2_error_info_handle,
}

impl ErrorInfo {
    /// Takes ownership of a raw `duckdb_v2_error_info_handle` (may be null).
    ///
    /// # Safety
    ///
    /// If non-null, `handle` must be an owned `duckdb_v2_error_info_handle`
    /// returned via an `err` out-parameter that nothing else will destroy.
    #[inline]
    pub const unsafe fn from_raw(handle: duckdb_v2_error_info_handle) -> Self {
        Self { handle }
    }

    /// Returns `true` if no error info handle was populated.
    #[inline]
    #[must_use]
    pub const fn is_null(&self) -> bool {
        self.handle.is_null()
    }

    /// Reads the `DUCKDB_V2_ERROR` code stored in this info handle, if any.
    #[must_use]
    pub fn code(&self) -> Option<DUCKDB_V2_ERROR> {
        if self.handle.is_null() {
            return None;
        }
        let mut out: DUCKDB_V2_ERROR = DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE;
        // SAFETY: `self.handle` is non-null and valid until drop.
        let rc = unsafe { duckdb_v2_error_info_get_code(self.handle, &raw mut out) };
        (rc == DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE).then_some(out)
    }

    /// Reads the formatted error text (including `"<Type> Error: "` prefix),
    /// if present.
    #[must_use]
    pub fn text(&self) -> Option<String> {
        if self.handle.is_null() {
            return None;
        }
        let mut out = duckdb_v2_str {
            ptr: std::ptr::null(),
            len: 0,
        };
        // SAFETY: `self.handle` is valid; `out` borrows from `self.handle`
        // until `self` is dropped.
        let rc = unsafe { duckdb_v2_error_info_get_text(self.handle, &raw mut out) };
        if rc != DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE || out.ptr.is_null() {
            return None;
        }
        // SAFETY: `out` is valid while `self.handle` is alive.
        Some(unsafe { v2_str_to_string(out) })
    }

    /// Reads the unprefixed raw error text body, if present.
    #[must_use]
    pub fn raw_text(&self) -> Option<String> {
        if self.handle.is_null() {
            return None;
        }
        let mut out = duckdb_v2_str {
            ptr: std::ptr::null(),
            len: 0,
        };
        // SAFETY: `self.handle` is valid; `out` borrows from `self.handle`.
        let rc = unsafe { duckdb_v2_error_info_get_raw_text(self.handle, &raw mut out) };
        if rc != DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE || out.ptr.is_null() {
            return None;
        }
        // SAFETY: `out` is valid while `self.handle` is alive.
        Some(unsafe { v2_str_to_string(out) })
    }

    /// Consumes `self`, converting into a [`V2Error`] using `fallback_code` if
    /// the handle was null or carried no code.
    #[must_use]
    pub fn into_v2_error(self, fallback_code: DUCKDB_V2_ERROR) -> V2Error {
        let code = self.code().unwrap_or(fallback_code);
        let message = self.text().unwrap_or_else(|| {
            format!("DuckDB v2 call failed with {code:?} (code {})", code as i64)
        });
        V2Error { code, message }
    }
}

impl Drop for ErrorInfo {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: `self.handle` is an owned error info handle; DuckDB
            // destroys it and nulls `self.handle`.
            let _ = unsafe { duckdb_v2_error_info_destroy(&raw mut self.handle) };
        }
    }
}

impl fmt::Debug for ErrorInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ErrorInfo")
            .field("handle", &self.handle)
            .finish()
    }
}

/// Converts a C API v2 return code and owned `err_handle` out-parameter into a
/// `Result<(), V2Error>`, always destroying any populated `err_handle`.
///
/// # Safety
///
/// `err_handle` must be null or an owned `duckdb_v2_error_info_handle` returned
/// by the just-completed C API v2 call.
pub unsafe fn check_v2(
    code: DUCKDB_V2_ERROR,
    err_handle: duckdb_v2_error_info_handle,
) -> Result<(), V2Error> {
    // SAFETY: caller transfers ownership of `err_handle` (possibly null).
    let info = unsafe { ErrorInfo::from_raw(err_handle) };
    if code == DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE {
        Ok(())
    } else {
        Err(info.into_v2_error(code))
    }
}

/// Populates `DuckDB`'s borrowed entry-point error slot (`*input.err`) on load
/// failure without destroying the slot.
///
/// **Precondition:** Only call this **after** `duckdb_rs_extension_api_v2_init`
/// has succeeded (`duckdb_extension_v2.h`: nothing in the V2 API may be called
/// before `get_api` succeeds).
///
/// # Safety
///
/// - The V2 C API dispatch table must already be initialised.
/// - `err_slot` must be either null or a valid pointer to a live
///   `duckdb_v2_error_info_handle` owned by `DuckDB` (such as `input.err`).
pub unsafe fn write_load_error(
    err_slot: *mut duckdb_v2_error_info_handle,
    code: DUCKDB_V2_ERROR,
    message: &str,
) {
    if err_slot.is_null() {
        return;
    }
    // SAFETY: `err_slot` is non-null per check above and points to DuckDB's live slot.
    let info = unsafe { *err_slot };
    if info.is_null() {
        return;
    }
    let effective_code = if code == DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE {
        DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API
    } else {
        code
    };
    let text = v2_str_from_rust(message);
    // SAFETY: V2 dispatch table is initialised and `info` is DuckDB's live error
    // handle; `text` outlives the call and DuckDB copies it internally. We never
    // destroy `info` because DuckDB owns it.
    unsafe {
        let _ = duckdb_v2_error_info_set_code(info, effective_code);
        let _ = duckdb_v2_error_info_set_text(info, &raw const text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v2_error_display_and_conversions() {
        let e = V2Error::api("bad input");
        assert_eq!(e.code, DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API);
        assert_eq!(e.to_string(), "bad input");

        let empty = V2Error::new(DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_INPUT_INVALID, "");
        assert!(empty.to_string().contains("2001"));
        assert!(empty.to_string().contains("DUCKDB_V2_ERROR_INPUT_INVALID"));

        let from_ext = V2Error::from(ExtensionError::new("from ext"));
        assert_eq!(from_ext.message, "from ext");
    }

    #[test]
    fn check_v2_succeeds_on_none_with_null_info() {
        // SAFETY: null error handle never calls FFI.
        assert!(
            unsafe { check_v2(DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE, std::ptr::null_mut()) }
                .is_ok()
        );
    }

    #[test]
    fn check_v2_reports_fallback_error_with_null_info() {
        // SAFETY: null error handle never calls FFI.
        let err = unsafe {
            check_v2(
                DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_INPUT_INVALID,
                std::ptr::null_mut(),
            )
        }
        .expect_err("non-zero code");
        assert_eq!(err.code, DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_INPUT_INVALID);
        assert!(err.message.contains("2001"));
    }

    #[test]
    fn write_load_error_ignores_null_slot_and_null_handle() {
        // SAFETY: null `err_slot` returns immediately without touching FFI.
        unsafe {
            write_load_error(
                std::ptr::null_mut(),
                DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API,
                "x",
            );
        }
        let mut null_info: duckdb_v2_error_info_handle = std::ptr::null_mut();
        // SAFETY: `*err_slot` is null, so `write_load_error` returns before FFI.
        unsafe {
            write_load_error(
                &raw mut null_info,
                DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE,
                "x",
            );
        }
    }
}
