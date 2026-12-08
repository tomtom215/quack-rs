// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! C API v2 extension entry point (`<name>_init_c_api_v2`).

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use libduckdb_sys::v2::{
    duckdb_rs_extension_api_v2_init, duckdb_v2_extension_handle, duckdb_v2_extension_input,
    DUCKDB_V2_ERROR,
};

use super::error::{write_load_error, V2Error};
use super::handles::{ContextHandle, ExtensionHandle};

/// Raw `DuckDB` C API v2 extension entry-point input struct.
pub type RawExtensionInput = duckdb_v2_extension_input;

/// The C API v2 version string requested from `DuckDB` 2.0.x during load.
pub const DUCKDB_V2_API_VERSION: &str = "v2.0.0";

/// Serializes process-wide V2 dispatch-table initialisation across concurrent
/// loads.
static V2_INIT_LOCK: Mutex<()> = Mutex::new(());

/// Records slot 0 of the first `duckdb_ext_api_v2` table published in this
/// process so a second incompatible `DuckDB` image in the same process cannot
/// silently overwrite the first engine's function pointers.
static V2_ENGINE_IDENTITY: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static ACTIVE_GET_API: std::cell::Cell<Option<unsafe extern "C" fn(duckdb_v2_extension_handle, *const c_char) -> *const c_void>> =
        const { std::cell::Cell::new(None) };
}

/// RAII guard clearing `ACTIVE_GET_API` even if `duckdb_rs_extension_api_v2_init`
/// unwinds (and tolerating thread-local teardown via `try_with`).
struct ActiveGetApiGuard;

impl Drop for ActiveGetApiGuard {
    fn drop(&mut self) {
        let _ = ACTIVE_GET_API.try_with(|cell| cell.set(None));
    }
}

/// Intercepts `input.get_api` so slot 0 engine identity is verified **before**
/// `duckdb_rs_extension_api_v2_init` stores any function pointers into the
/// process-wide V2 dispatch table.
unsafe extern "C" fn checked_get_api_v2(
    extension: duckdb_v2_extension_handle,
    version: *const c_char,
) -> *const c_void {
    let Ok(Some(real)) = ACTIVE_GET_API.try_with(std::cell::Cell::get) else {
        return std::ptr::null();
    };
    // SAFETY: delegates to DuckDB's real `get_api` pointer.
    let table = unsafe { real(extension, version) };
    if table.is_null() {
        return std::ptr::null();
    }
    // Read slot 0 (first function pointer of `duckdb_ext_api_v2`) as the
    // loaded engine image identity.
    // SAFETY: `table` is a non-null pointer to `duckdb_ext_api_v2`, whose first
    // field is a function pointer (`usize`-sized).
    let slot0 = unsafe { *table.cast::<usize>() };
    if slot0 != 0 {
        match V2_ENGINE_IDENTITY.compare_exchange(0, slot0, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {}
            Err(existing) if existing == slot0 => {}
            Err(_) => {
                return std::ptr::null();
            }
        }
    }
    table
}

/// Initialises the `DuckDB` C API v2 dispatch table and runs `register`.
///
/// Safety and error-reporting invariants (`duckdb_extension_v2.h`):
///
/// 1. Validates `input`, `input.extension`, `input.context`, and `version`
///    (rejecting interior NUL bytes before `duckdb_rs_extension_api_v2_init`
///    can panic).
/// 2. Serialises dispatch-table initialisation with a process-wide mutex and
///    refuses a second `DuckDB` library image via slot-0 identity before any
///    static pointer is overwritten.
/// 3. If `get_api` / `duckdb_rs_extension_api_v2_init` fails, returns
///    immediately **without touching `*input.err`**: nothing in the V2 API may
///    be called before `get_api` succeeds, and `DuckDB` has already recorded
///    why `get_api` refused.
/// 4. Wraps the entire registration body in [`std::panic::catch_unwind`],
///    reporting both `Err(V2Error)` and panics through [`write_load_error`]
///    without ever destroying `DuckDB`'s owned `*input.err` handle.
///
/// # Safety
///
/// `input` must be the `duckdb_v2_extension_input` pointer passed by `DuckDB`
/// into `<name>_init_c_api_v2`.
pub unsafe fn init_extension_v2<F>(
    input: *mut duckdb_v2_extension_input,
    api_version: &str,
    register: F,
) where
    F: FnOnce(ExtensionHandle<'_>, ContextHandle<'_>) -> Result<(), V2Error>,
{
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if input.is_null() || api_version.as_bytes().contains(&0) {
            return;
        }
        // SAFETY: `input` was checked non-null and is valid for this entry point.
        let inp = unsafe { &*input };
        if inp.extension.is_null() || inp.context.is_null() {
            return;
        }
        let Some(real_get_api) = inp.get_api else {
            // Statically linked V2 extensions pass `get_api == NULL` and resolve
            // symbols directly; loadable-extension-v2 requires a non-null table.
            return;
        };

        let init_ok = {
            let _guard = V2_INIT_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if ACTIVE_GET_API
                .try_with(|cell| cell.set(Some(real_get_api)))
                .is_err()
            {
                return;
            }
            let _api_guard = ActiveGetApiGuard;

            let wrapped = duckdb_v2_extension_input {
                get_api: Some(checked_get_api_v2),
                extension: inp.extension,
                context: inp.context,
                err: inp.err,
            };

            // SAFETY: `wrapped` is valid for this call and `api_version` has no
            // interior NUL byte.
            let res = unsafe { duckdb_rs_extension_api_v2_init(&wrapped, api_version) };
            matches!(res, Ok(true))
        };

        if !init_ok {
            // Do NOT touch `*inp.err`: if `get_api` failed, DuckDB already
            // recorded the error and the V2 dispatch table is not guaranteed to
            // be populated for this engine.
            return;
        }

        // SAFETY: `inp.extension` and `inp.context` are non-null and borrowed
        // for the duration of this entry point.
        let ext = unsafe { ExtensionHandle::from_raw(inp.extension) };
        // SAFETY: as above.
        let ctx = unsafe { ContextHandle::from_raw(inp.context) };

        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| register(ext, ctx))) {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                // SAFETY: V2 dispatch table is initialised and `inp.err` is
                // DuckDB's live borrowed error slot.
                unsafe { write_load_error(inp.err, err.code, &err.to_string()) };
            }
            Err(payload) => {
                let detail = crate::callback::take_panic_message(payload);
                let msg = format!("panic during v2 extension init: {detail}");
                // SAFETY: V2 dispatch table is initialised and `inp.err` is
                // DuckDB's live borrowed error slot.
                unsafe {
                    write_load_error(
                        inp.err,
                        DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_RUNTIME_INTERNAL,
                        &msg,
                    );
                }
            }
        }
    }));
}

/// Generates the `DuckDB` C API v2 entry point `<name>_init_c_api_v2`.
///
/// The exported symbol has the exact signature `DuckDB` 2.0 expects for
/// `C_STRUCT_UNSTABLE` v2 loadable extensions:
///
/// ```c
/// void <name>_init_c_api_v2(struct duckdb_v2_extension_input *input);
/// ```
///
/// # Example
///
/// ```rust,ignore
/// use quack_rs::v2::{ContextHandle, ExtensionHandle, V2Error};
///
/// fn register(_ext: ExtensionHandle<'_>, ctx: ContextHandle<'_>) -> Result<(), V2Error> {
///     let _factory = ctx.factory()?;
///     Ok(())
/// }
///
/// quack_rs::v2_entry_point!(my_ext_init_c_api_v2, |ext, ctx| register(ext, ctx));
/// ```
#[macro_export]
macro_rules! v2_entry_point {
    ($fn_name:ident, |$ext:ident, $ctx:ident| $body:expr) => {
        $crate::__quack_rs_refuse_panic_abort!();

        /// `DuckDB` C API v2 extension entry point (generated by
        /// `v2_entry_point!`).
        ///
        /// # Safety
        ///
        /// Must only be called by `DuckDB`'s extension loader with a valid
        /// `duckdb_v2_extension_input` pointer.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $fn_name(input: *mut $crate::v2::RawExtensionInput) {
            let __quack_rs_v2_register =
                |$ext: $crate::v2::ExtensionHandle<'_>, $ctx: $crate::v2::ContextHandle<'_>| $body;
            // SAFETY: DuckDB passes a valid `duckdb_v2_extension_input` for the
            // duration of the entry point call.
            unsafe {
                $crate::v2::init_extension_v2(
                    input,
                    $crate::v2::DUCKDB_V2_API_VERSION,
                    __quack_rs_v2_register,
                );
            }
        }
    };
    ($fn_name:ident, api_version = $ver:expr, |$ext:ident, $ctx:ident| $body:expr) => {
        $crate::__quack_rs_refuse_panic_abort!();

        /// `DuckDB` C API v2 extension entry point (generated by
        /// `v2_entry_point!`).
        ///
        /// # Safety
        ///
        /// Must only be called by `DuckDB`'s extension loader with a valid
        /// `duckdb_v2_extension_input` pointer.
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $fn_name(input: *mut $crate::v2::RawExtensionInput) {
            let __quack_rs_v2_ver: &str = $ver;
            let __quack_rs_v2_register =
                |$ext: $crate::v2::ExtensionHandle<'_>, $ctx: $crate::v2::ContextHandle<'_>| $body;
            // SAFETY: DuckDB passes a valid `duckdb_v2_extension_input` for the
            // duration of the entry point call.
            unsafe {
                $crate::v2::init_extension_v2(input, __quack_rs_v2_ver, __quack_rs_v2_register);
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    crate::v2_entry_point!(test_v2_entry_default, |_ext, _ctx| Ok(()));
    crate::v2_entry_point!(
        test_v2_entry_custom,
        api_version = "v2.0.0",
        |_ext, _ctx| { Ok(()) }
    );

    #[test]
    fn init_extension_v2_refuses_null_input_and_invalid_fields_without_calling_register() {
        let mut called = false;
        // SAFETY: null input returns immediately before dereferencing or calling FFI.
        unsafe {
            init_extension_v2(std::ptr::null_mut(), DUCKDB_V2_API_VERSION, |_, _| {
                called = true;
                Ok(())
            });
        }
        assert!(!called);

        let mut empty = duckdb_v2_extension_input {
            get_api: None,
            extension: std::ptr::null_mut(),
            context: std::ptr::null_mut(),
            err: std::ptr::null_mut(),
        };
        // SAFETY: interior NUL in `api_version` returns before reading `input`.
        unsafe {
            init_extension_v2(&raw mut empty, "v2.0\0.0", |_, _| {
                called = true;
                Ok(())
            });
        }
        assert!(!called);

        // SAFETY: null `extension`/`context`/`get_api` returns before FFI.
        unsafe {
            init_extension_v2(&raw mut empty, DUCKDB_V2_API_VERSION, |_, _| {
                called = true;
                Ok(())
            });
        }
        assert!(!called);

        // Both macro forms compile and safely reject null input.
        // SAFETY: null input is rejected cleanly.
        unsafe {
            test_v2_entry_default(std::ptr::null_mut());
            test_v2_entry_custom(std::ptr::null_mut());
        }
    }
}
