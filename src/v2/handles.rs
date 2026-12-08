// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Lifetime-bound handle wrappers for `DuckDB` C API v2 entry points.
//!
//! `ExtensionHandle<'a>`, `ContextHandle<'a>`, and `FactoryHandle<'a>` are all
//! **borrowed** from `DuckDB` for the duration of the callback or entry point
//! (`duckdb_v2.h`): none of them is destroyed by the extension, and none may
//! escape its callback lifetime `'a`.

use std::marker::PhantomData;

use libduckdb_sys::v2::{
    duckdb_v2_context_get_factory, duckdb_v2_context_handle, duckdb_v2_error_info_handle,
    duckdb_v2_extension_handle, duckdb_v2_factory_handle, duckdb_v2_library_version, duckdb_v2_str,
};

use super::error::{check_v2, V2Error};
use super::str::v2_str_to_string;

/// Borrowed `duckdb_v2_extension_handle` passed into `<name>_init_c_api_v2`.
///
/// Used to register functions, types, pragmas, copy handlers, custom options,
/// and log sinks during extension load. Never destroyed by the extension.
#[derive(Clone, Copy)]
pub struct ExtensionHandle<'a> {
    raw: duckdb_v2_extension_handle,
    _borrow: PhantomData<&'a ()>,
}

impl ExtensionHandle<'_> {
    /// Wraps a borrowed `duckdb_v2_extension_handle`.
    ///
    /// # Safety
    ///
    /// `raw` must be a valid, non-null `duckdb_v2_extension_handle` borrowed
    /// for at least `'a`.
    #[inline]
    #[must_use]
    pub const unsafe fn from_raw(raw: duckdb_v2_extension_handle) -> Self {
        Self {
            raw,
            _borrow: PhantomData,
        }
    }

    /// Returns the raw `duckdb_v2_extension_handle`.
    #[inline]
    #[must_use]
    pub const fn as_raw(self) -> duckdb_v2_extension_handle {
        self.raw
    }
}

impl core::fmt::Debug for ExtensionHandle<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ExtensionHandle")
            .field("raw", &self.raw)
            .finish()
    }
}

/// Borrowed `duckdb_v2_context_handle` passed into `<name>_init_c_api_v2` (and
/// V2 callbacks).
///
/// Valid only for the duration of the entry point / callback; never retained or
/// destroyed by the extension.
#[derive(Clone, Copy)]
pub struct ContextHandle<'a> {
    raw: duckdb_v2_context_handle,
    _borrow: PhantomData<&'a ()>,
}

impl<'a> ContextHandle<'a> {
    /// Wraps a borrowed `duckdb_v2_context_handle`.
    ///
    /// # Safety
    ///
    /// `raw` must be a valid, non-null `duckdb_v2_context_handle` borrowed for
    /// at least `'a`.
    #[inline]
    #[must_use]
    pub const unsafe fn from_raw(raw: duckdb_v2_context_handle) -> Self {
        Self {
            raw,
            _borrow: PhantomData,
        }
    }

    /// Returns the raw `duckdb_v2_context_handle`.
    #[inline]
    #[must_use]
    pub const fn as_raw(self) -> duckdb_v2_context_handle {
        self.raw
    }

    /// Borrows the [`FactoryHandle`] associated with this context.
    ///
    /// The factory reaches the context's catalog and settings within its active
    /// transaction and shares the same borrow lifetime `'a`.
    ///
    /// # Errors
    ///
    /// Returns [`V2Error`] if `duckdb_v2_context_get_factory` fails.
    pub fn factory(&self) -> Result<FactoryHandle<'a>, V2Error> {
        let mut factory: duckdb_v2_factory_handle = std::ptr::null_mut();
        let mut err: duckdb_v2_error_info_handle = std::ptr::null_mut();
        // SAFETY: `self.raw` is a valid borrowed context handle; out-pointers are valid.
        let rc = unsafe { duckdb_v2_context_get_factory(self.raw, &raw mut factory, &raw mut err) };
        // SAFETY: `err` is null or an owned error info handle from the call above.
        unsafe { check_v2(rc, err) }?;
        if factory.is_null() {
            return Err(V2Error::api("duckdb_v2_context_get_factory returned null"));
        }
        // SAFETY: `factory` is borrowed from `self.raw` for lifetime `'a`.
        Ok(unsafe { FactoryHandle::from_raw(factory) })
    }
}

impl core::fmt::Debug for ContextHandle<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ContextHandle")
            .field("raw", &self.raw)
            .finish()
    }
}

/// Borrowed `duckdb_v2_factory_handle` obtained from an instance, connection,
/// or [`ContextHandle::factory`].
///
/// Used to construct V2 logical types, values, data chunks, and column data
/// collections. Never destroyed by the extension.
#[derive(Clone, Copy)]
pub struct FactoryHandle<'a> {
    raw: duckdb_v2_factory_handle,
    _borrow: PhantomData<&'a ()>,
}

impl FactoryHandle<'_> {
    /// Wraps a borrowed `duckdb_v2_factory_handle`.
    ///
    /// # Safety
    ///
    /// `raw` must be a valid, non-null `duckdb_v2_factory_handle` borrowed for
    /// at least `'a`.
    #[inline]
    #[must_use]
    pub const unsafe fn from_raw(raw: duckdb_v2_factory_handle) -> Self {
        Self {
            raw,
            _borrow: PhantomData,
        }
    }

    /// Returns the raw `duckdb_v2_factory_handle`.
    #[inline]
    #[must_use]
    pub const fn as_raw(self) -> duckdb_v2_factory_handle {
        self.raw
    }
}

impl core::fmt::Debug for FactoryHandle<'_> {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FactoryHandle")
            .field("raw", &self.raw)
            .finish()
    }
}

/// Queries the running `DuckDB` library version through the C API v2
/// (`duckdb_v2_library_version`).
///
/// # Errors
///
/// Returns [`V2Error`] if `duckdb_v2_library_version` fails.
///
/// # Safety
///
/// The C API v2 dispatch table must already be initialised (e.g., inside the
/// closure passed to [`super::init_extension_v2`]).
pub unsafe fn library_version() -> Result<String, V2Error> {
    let mut ver = duckdb_v2_str {
        ptr: std::ptr::null(),
        len: 0,
    };
    let mut err: duckdb_v2_error_info_handle = std::ptr::null_mut();
    // SAFETY: V2 dispatch table is initialised per caller's contract.
    let rc = unsafe { duckdb_v2_library_version(&raw mut ver, &raw mut err) };
    // SAFETY: `err` is null or an owned error info handle from the call above.
    unsafe { check_v2(rc, err) }?;
    // SAFETY: `ver` points to DuckDB's static version string.
    Ok(unsafe { v2_str_to_string(ver) })
}
