// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Safe conversions for `DuckDB` C API v2 `duckdb_v2_str` byte-slice views.
//!
//! Unlike C API v1's NUL-terminated `const char *`, `duckdb_v2_str` is an
//! explicit `{ ptr, len }` view (`duckdb_v2.h`): `{ NULL, 0 }` represents an
//! empty string, and `ptr == NULL` with `len != 0` is invalid.

use std::os::raw::c_char;

use super::ffi::{duckdb_v2_str, idx_t};

/// Builds a borrowed `duckdb_v2_str` view over a Rust `&str`.
///
/// The returned `duckdb_v2_str` borrows `s`'s buffer and must not outlive `s`.
/// An empty `&str` produces `{ ptr: null(), len: 0 }`, matching `duckdb_v2.h`.
#[inline]
#[must_use]
pub const fn v2_str_from_rust(s: &str) -> duckdb_v2_str {
    if s.is_empty() {
        duckdb_v2_str {
            ptr: std::ptr::null(),
            len: 0,
        }
    } else {
        duckdb_v2_str {
            ptr: s.as_ptr().cast::<c_char>(),
            len: s.len() as idx_t,
        }
    }
}

/// Views a `duckdb_v2_str` as a borrowed byte slice, returning `&[]` when
/// `s.ptr` is null or `s.len == 0` (or overflows `isize::MAX`).
///
/// # Safety
///
/// If `s.ptr` is non-null and `s.len > 0`, `s.ptr` must point to `s.len`
/// initialized readable bytes valid for lifetime `'a`.
#[inline]
#[must_use]
pub unsafe fn v2_str_as_bytes<'a>(s: duckdb_v2_str) -> &'a [u8] {
    if s.ptr.is_null() || s.len == 0 {
        return &[];
    }
    let Ok(len) = usize::try_from(s.len) else {
        return &[];
    };
    if len > isize::MAX as usize {
        return &[];
    }
    // SAFETY: `s.ptr` is non-null and points to `len <= isize::MAX` readable
    // bytes valid for `'a` per caller's contract.
    unsafe { core::slice::from_raw_parts(s.ptr.cast::<u8>(), len) }
}

/// Copies a `duckdb_v2_str` into an owned UTF-8 [`String`] (using lossy UTF-8
/// conversion if any non-UTF-8 byte is present).
///
/// # Safety
///
/// Same preconditions as [`v2_str_as_bytes`].
#[must_use]
pub unsafe fn v2_str_to_string(s: duckdb_v2_str) -> String {
    // SAFETY: forwarded from caller's contract.
    let bytes = unsafe { v2_str_as_bytes(s) };
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_non_empty_roundtrip() {
        let empty = v2_str_from_rust("");
        assert!(empty.ptr.is_null());
        assert_eq!(empty.len, 0);
        // SAFETY: empty `{NULL, 0}` view.
        assert_eq!(unsafe { v2_str_to_string(empty) }, "");

        let hello = "hello v2";
        let view = v2_str_from_rust(hello);
        assert!(!view.ptr.is_null());
        assert_eq!(view.len, 8);
        // SAFETY: `view` borrows `hello`, which is alive here.
        assert_eq!(unsafe { v2_str_to_string(view) }, "hello v2");
    }

    #[test]
    fn null_ptr_with_nonzero_len_yields_empty_safely() {
        let bad = duckdb_v2_str {
            ptr: std::ptr::null(),
            len: 42,
        };
        // SAFETY: null pointer short-circuits before dereference.
        assert_eq!(unsafe { v2_str_as_bytes(bad) }, &[] as &[u8]);
    }

    #[test]
    fn excessive_length_yields_empty_safely() {
        let byte: u8 = b'x';
        let zero_len = duckdb_v2_str {
            ptr: (&raw const byte).cast::<c_char>(),
            len: 0,
        };
        // SAFETY: zero length returns `&[]` before reading bytes.
        assert_eq!(unsafe { v2_str_as_bytes(zero_len) }, &[] as &[u8]);

        let huge = duckdb_v2_str {
            ptr: (&raw const byte).cast::<c_char>(),
            len: u64::try_from(isize::MAX).expect("isize::MAX is positive") + 1,
        };
        // SAFETY: length > isize::MAX returns `&[]` before creating a slice.
        assert_eq!(unsafe { v2_str_as_bytes(huge) }, &[] as &[u8]);
    }
}
