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

use super::ffi::{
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

#[cfg(test)]
#[allow(
    clippy::used_underscore_items,
    reason = "tests construct opaque C ABI handle structs mirroring duckdb_v2.h"
)]
mod tests {
    use std::cell::Cell;

    use super::super::ffi::test_support::DispatchTestGuard;
    use super::super::ffi::{
        self, DUCKDB_V2_ERROR, SLOT_CONTEXT_GET_FACTORY, SLOT_LIBRARY_VERSION,
    };
    use super::super::str::v2_str_from_rust;
    use super::*;

    thread_local! {
        static MOCK_FACTORY: Cell<duckdb_v2_factory_handle> =
            const { Cell::new(std::ptr::null_mut()) };
        static FAIL_CALL: Cell<bool> = const { Cell::new(false) };
    }

    unsafe extern "C" fn mock_get_factory(
        _ctx: duckdb_v2_context_handle,
        out_factory: *mut duckdb_v2_factory_handle,
        _err: *mut duckdb_v2_error_info_handle,
    ) -> DUCKDB_V2_ERROR {
        if FAIL_CALL.with(Cell::get) {
            return DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_RESOURCE_CONNECTION;
        }
        unsafe { *out_factory = MOCK_FACTORY.with(Cell::get) };
        DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE
    }

    unsafe extern "C" fn mock_lib_version(
        out_ver: *mut duckdb_v2_str,
        _err: *mut duckdb_v2_error_info_handle,
    ) -> DUCKDB_V2_ERROR {
        if FAIL_CALL.with(Cell::get) {
            return DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API;
        }
        unsafe { *out_ver = v2_str_from_rust("v2.0.1") };
        DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE
    }

    #[test]
    fn handle_raw_roundtrips_and_factory_and_library_version_dispatch() {
        let mut ext_marker = 0u8;
        let ext_ptr = (&raw mut ext_marker).cast::<ffi::_duckdb_extension_info>();
        let ext = unsafe { ExtensionHandle::from_raw(ext_ptr) };
        assert_eq!(ext.as_raw(), ext_ptr);

        let mut ctx_val = ffi::_duckdb_v2_context {
            internal_ptr: std::ptr::null_mut(),
        };
        let ctx_ptr: duckdb_v2_context_handle = &raw mut ctx_val;
        let ctx = unsafe { ContextHandle::from_raw(ctx_ptr) };
        assert_eq!(ctx.as_raw(), ctx_ptr);

        let mut factory_val = ffi::_duckdb_v2_factory {
            internal_ptr: std::ptr::null_mut(),
        };
        let factory_ptr: duckdb_v2_factory_handle = &raw mut factory_val;
        let factory = unsafe { FactoryHandle::from_raw(factory_ptr) };
        assert_eq!(factory.as_raw(), factory_ptr);

        let mut table = [std::ptr::null::<()>(); 552];
        let f_factory: unsafe extern "C" fn(
            duckdb_v2_context_handle,
            *mut duckdb_v2_factory_handle,
            *mut duckdb_v2_error_info_handle,
        ) -> DUCKDB_V2_ERROR = mock_get_factory;
        let f_version: unsafe extern "C" fn(
            *mut duckdb_v2_str,
            *mut duckdb_v2_error_info_handle,
        ) -> DUCKDB_V2_ERROR = mock_lib_version;
        table[SLOT_CONTEXT_GET_FACTORY] = f_factory as *const ();
        table[SLOT_LIBRARY_VERSION] = f_version as *const ();
        let _guard = DispatchTestGuard::lock_and_install(&table);

        FAIL_CALL.with(|c| c.set(false));
        MOCK_FACTORY.with(|c| c.set(factory_ptr));
        let got_factory = ctx.factory().expect("mock factory");
        assert_eq!(got_factory.as_raw(), factory_ptr);
        assert_eq!(
            unsafe { library_version() }.expect("mock version"),
            "v2.0.1"
        );

        // Null factory with NONE status returns error.
        MOCK_FACTORY.with(|c| c.set(std::ptr::null_mut()));
        assert!(ctx.factory().is_err());

        // Error status code propagates through `check_v2`.
        FAIL_CALL.with(|c| c.set(true));
        let err = ctx.factory().expect_err("mock error");
        assert_eq!(
            err.code,
            DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_RESOURCE_CONNECTION
        );
        assert!(unsafe { library_version() }.is_err());
    }
}
