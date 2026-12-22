// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! C API v2 extension entry point (`<name>_init_c_api_v2`).

use std::ffi::CString;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use super::error::{write_load_error, V2Error};
use super::ffi::{duckdb_v2_extension_input, load_v2_table, slot0_addr, DUCKDB_V2_ERROR};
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

/// Claims `cell` for `slot0` if non-zero, refusing a different non-zero image
/// address once the first engine image has been recorded.
fn claim_v2_engine(cell: &AtomicUsize, slot0: usize) -> bool {
    if slot0 == 0 {
        return true;
    }
    match cell.compare_exchange(0, slot0, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => true,
        Err(existing) => existing == slot0,
    }
}

/// Initialises the `DuckDB` C API v2 dispatch table and runs `register`.
///
/// The loader enforces the exact release stamp. `api_version` selects the
/// table from that host. An interior NUL stops initialization before
/// `get_api`, so only the loader can report the missing initialization.
/// A second engine image receives an error through its own table.
///
/// Safety and error-reporting invariants (`duckdb_extension_v2.h`):
///
/// 1. Validates `input`, `input.extension`, `input.context`, and `api_version`
///    (rejecting interior NUL bytes).
/// 2. Serialises dispatch-table initialisation with a process-wide mutex and
///    refuses a second `DuckDB` library image via slot-0 identity before any
///    static pointer is overwritten.
/// 3. If `get_api` fails, returns immediately **without touching `*input.err`**:
///    nothing in the V2 API may be called before `get_api` succeeds, and
///    `DuckDB` has already recorded why `get_api` refused.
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
    let _ = crate::callback::catch_ffi_panic(|| {
        if input.is_null() {
            return;
        }
        let Ok(version_cstr) = CString::new(api_version) else {
            return;
        };
        // SAFETY: `input` was checked non-null and is valid for this entry point.
        let inp = unsafe { &*input };
        if inp.extension.is_null() || inp.context.is_null() {
            return;
        }
        let Some(real_get_api) = inp.get_api else {
            // Statically linked V2 extensions pass `get_api == NULL` and resolve
            // symbols directly; loadable extensions require a non-null table.
            return;
        };

        let init_ok = {
            let _guard = V2_INIT_LOCK
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            // SAFETY: delegates to DuckDB's `get_api` with its borrowed extension
            // handle and NUL-terminated API version string.
            let table = unsafe { real_get_api(inp.extension, version_cstr.as_ptr()) };
            if table.is_null() {
                false
            } else {
                // SAFETY: `table` is non-null and points to `duckdb_ext_api_v2`.
                let slot0 = unsafe { slot0_addr(table) };
                if claim_v2_engine(&V2_ENGINE_IDENTITY, slot0) {
                    // SAFETY: `table` is a valid `DuckDB` 2.0.1 `duckdb_ext_api_v2`.
                    unsafe { load_v2_table(table) };
                    true
                } else {
                    // SAFETY: get_api succeeded for this caller. Its error
                    // handle belongs to this table, never the published one.
                    unsafe { super::ffi::refuse_second_image(table, inp.err) };
                    false
                }
            }
        };

        if !init_ok {
            // Either get_api recorded its own failure or we already reported
            // the mismatch through the caller's table.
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
    });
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
#[allow(
    clippy::used_underscore_items,
    reason = "tests construct opaque C ABI handle structs mirroring duckdb_v2.h"
)]
mod tests {
    use std::cell::{Cell, RefCell};
    use std::ffi::{c_char, c_void};

    use super::super::ffi::test_support::DispatchTestGuard;
    use super::super::ffi::{
        self, duckdb_v2_error_info_handle, duckdb_v2_extension_handle, duckdb_v2_str,
        SLOT_ERROR_INFO_SET_CODE, SLOT_ERROR_INFO_SET_TEXT,
    };
    use super::*;

    crate::v2_entry_point!(test_v2_entry_default, |_ext, _ctx| Ok(()));
    crate::v2_entry_point!(
        test_v2_entry_custom,
        api_version = "v2.0.0",
        |_ext, _ctx| { Ok(()) }
    );

    thread_local! {
        static MOCK_TABLE_PTR: Cell<*const c_void> = const { Cell::new(std::ptr::null()) };
        static GET_API_CALLED: Cell<bool> = const { Cell::new(false) };
        static LAST_CODE: Cell<Option<DUCKDB_V2_ERROR>> = const { Cell::new(None) };
        static LAST_TEXT: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    unsafe extern "C" fn mock_get_api(
        _ext: duckdb_v2_extension_handle,
        _ver: *const c_char,
    ) -> *const c_void {
        GET_API_CALLED.with(|c| c.set(true));
        MOCK_TABLE_PTR.with(Cell::get)
    }

    unsafe extern "C" fn mock_set_code(
        _info: duckdb_v2_error_info_handle,
        code: DUCKDB_V2_ERROR,
    ) -> DUCKDB_V2_ERROR {
        LAST_CODE.with(|c| c.set(Some(code)));
        DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE
    }

    unsafe extern "C" fn mock_set_text(
        _info: duckdb_v2_error_info_handle,
        text: *const duckdb_v2_str,
    ) -> DUCKDB_V2_ERROR {
        let s = unsafe { super::super::str::v2_str_to_string(*text) };
        LAST_TEXT.with(|t| *t.borrow_mut() = Some(s));
        DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE
    }

    unsafe extern "C" fn second_set_text(
        _info: duckdb_v2_error_info_handle,
        text: *const duckdb_v2_str,
    ) -> DUCKDB_V2_ERROR {
        // SAFETY: the caller keeps the borrowed error text live for this call.
        let message = unsafe { super::super::str::v2_str_to_string(*text) };
        LAST_TEXT.with(|t| *t.borrow_mut() = Some(format!("second: {message}")));
        DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE
    }

    #[test]
    fn second_image_uses_its_own_error_slot_and_leaves_dispatch_intact() {
        let mut first = [std::ptr::null::<()>(); 552];
        first[0] = mock_set_text as *const ();
        first[SLOT_ERROR_INFO_SET_CODE] = mock_set_code as *const ();
        first[SLOT_ERROR_INFO_SET_TEXT] = mock_set_text as *const ();
        let mut second = first;
        second[0] = second_set_text as *const ();
        second[SLOT_ERROR_INFO_SET_TEXT] = second_set_text as *const ();
        let _guard = DispatchTestGuard::lock_and_install(&first);
        let mut ctx = ffi::_duckdb_v2_context {
            internal_ptr: std::ptr::null_mut(),
        };
        let mut err = ffi::_duckdb_v2_error_info {
            internal_ptr: std::ptr::null_mut(),
        };
        let mut handle = &raw mut err;
        let mut marker = 0u8;
        let mut input = duckdb_v2_extension_input {
            get_api: Some(mock_get_api),
            extension: (&raw mut marker).cast(),
            context: &raw mut ctx,
            err: &raw mut handle,
        };
        let mut calls = 0;
        for table in [&first, &first, &second] {
            MOCK_TABLE_PTR.with(|c| c.set(table.as_ptr().cast()));
            // SAFETY: the mock table and borrowed handles outlive registration.
            unsafe {
                init_extension_v2(&raw mut input, DUCKDB_V2_API_VERSION, |_, _| {
                    calls += 1;
                    Ok(())
                });
            }
        }
        V2_ENGINE_IDENTITY.store(0, Ordering::Release);
        assert_eq!(calls, 2);
        assert_eq!(
            LAST_CODE.with(Cell::get),
            Some(DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API)
        );
        LAST_TEXT.with(|t| {
            assert!(t
                .borrow()
                .as_deref()
                .unwrap()
                .starts_with("second: quack-rs v2"));
        });
        // SAFETY: the guard keeps the original dispatch and mock slot live.
        unsafe { write_load_error(input.err, DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API, "first") };
        LAST_TEXT.with(|t| assert_eq!(t.borrow().as_deref(), Some("first")));
    }

    #[test]
    fn claim_v2_engine_accepts_zero_and_first_image_and_refuses_second() {
        let cell = AtomicUsize::new(0);
        assert!(claim_v2_engine(&cell, 0));
        assert_eq!(cell.load(Ordering::Acquire), 0);
        assert!(claim_v2_engine(&cell, 0x1000));
        assert_eq!(cell.load(Ordering::Acquire), 0x1000);
        assert!(claim_v2_engine(&cell, 0x1000));
        assert!(!claim_v2_engine(&cell, 0x2000));
        assert_eq!(cell.load(Ordering::Acquire), 0x1000);
    }

    #[test]
    fn init_extension_v2_refuses_null_input_and_invalid_fields_without_calling_register() {
        let mut called = false;
        GET_API_CALLED.with(|c| c.set(false));

        unsafe {
            init_extension_v2(std::ptr::null_mut(), DUCKDB_V2_API_VERSION, |_, _| {
                called = true;
                Ok(())
            });
        }
        assert!(!called);
        assert!(!GET_API_CALLED.with(Cell::get));

        let mut ext_marker = 0_u8;
        let mut ctx_val = ffi::_duckdb_v2_context {
            internal_ptr: std::ptr::null_mut(),
        };
        let ext_ptr = (&raw mut ext_marker).cast::<ffi::_duckdb_extension_info>();
        let ctx_ptr = &raw mut ctx_val;

        for (mut input, version) in [
            (
                duckdb_v2_extension_input {
                    get_api: Some(mock_get_api),
                    extension: ext_ptr,
                    context: ctx_ptr,
                    err: std::ptr::null_mut(),
                },
                "v2.0\0.0",
            ),
            (
                duckdb_v2_extension_input {
                    get_api: Some(mock_get_api),
                    extension: std::ptr::null_mut(),
                    context: std::ptr::null_mut(),
                    err: std::ptr::null_mut(),
                },
                DUCKDB_V2_API_VERSION,
            ),
            (
                duckdb_v2_extension_input {
                    get_api: Some(mock_get_api),
                    extension: ext_ptr,
                    context: std::ptr::null_mut(),
                    err: std::ptr::null_mut(),
                },
                DUCKDB_V2_API_VERSION,
            ),
            (
                duckdb_v2_extension_input {
                    get_api: Some(mock_get_api),
                    extension: std::ptr::null_mut(),
                    context: ctx_ptr,
                    err: std::ptr::null_mut(),
                },
                DUCKDB_V2_API_VERSION,
            ),
            (
                duckdb_v2_extension_input {
                    get_api: None,
                    extension: ext_ptr,
                    context: ctx_ptr,
                    err: std::ptr::null_mut(),
                },
                DUCKDB_V2_API_VERSION,
            ),
        ] {
            GET_API_CALLED.with(|c| c.set(false));
            unsafe {
                init_extension_v2(&raw mut input, version, |_, _| {
                    called = true;
                    Ok(())
                });
            }
            assert!(!called);
            assert!(!GET_API_CALLED.with(Cell::get));
        }

        // Both macro forms compile and safely reject null input.
        unsafe {
            test_v2_entry_default(std::ptr::null_mut());
            test_v2_entry_custom(std::ptr::null_mut());
        }
    }

    #[test]
    fn init_extension_v2_runs_register_and_reports_errors_and_panics() {
        let mut table = [std::ptr::null::<()>(); 552];
        let set_code_fn: unsafe extern "C" fn(
            duckdb_v2_error_info_handle,
            DUCKDB_V2_ERROR,
        ) -> DUCKDB_V2_ERROR = mock_set_code;
        let set_text_fn: unsafe extern "C" fn(
            duckdb_v2_error_info_handle,
            *const duckdb_v2_str,
        ) -> DUCKDB_V2_ERROR = mock_set_text;
        table[SLOT_ERROR_INFO_SET_CODE] = set_code_fn as *const ();
        table[SLOT_ERROR_INFO_SET_TEXT] = set_text_fn as *const ();

        let _guard = DispatchTestGuard::lock_and_install(&table);

        let mut ext_marker = 0u8;
        let mut ctx_val = ffi::_duckdb_v2_context {
            internal_ptr: std::ptr::null_mut(),
        };
        let mut err_val = ffi::_duckdb_v2_error_info {
            internal_ptr: std::ptr::null_mut(),
        };
        let mut err_handle: duckdb_v2_error_info_handle = &raw mut err_val;
        let mut input = duckdb_v2_extension_input {
            get_api: Some(mock_get_api),
            extension: (&raw mut ext_marker).cast::<ffi::_duckdb_extension_info>(),
            context: &raw mut ctx_val,
            err: &raw mut err_handle,
        };

        // Null table returned from `get_api` must skip `register` and not touch `err`.
        MOCK_TABLE_PTR.with(|c| c.set(std::ptr::null()));
        LAST_CODE.with(|c| c.set(None));
        let mut ran = false;
        unsafe {
            init_extension_v2(&raw mut input, DUCKDB_V2_API_VERSION, |_, _| {
                ran = true;
                Ok(())
            });
        }
        assert!(!ran);
        assert_eq!(LAST_CODE.with(Cell::get), None);

        // Non-null table: `register` runs and `Ok(())` leaves `err` untouched.
        MOCK_TABLE_PTR.with(|c| c.set(table.as_ptr().cast::<c_void>()));
        let expected_ext = input.extension;
        let expected_ctx = input.context;
        unsafe {
            init_extension_v2(&raw mut input, DUCKDB_V2_API_VERSION, |ext, ctx| {
                assert_eq!(ext.as_raw(), expected_ext);
                assert_eq!(ctx.as_raw(), expected_ctx);
                ran = true;
                Ok(())
            });
        }
        assert!(ran);
        assert_eq!(LAST_CODE.with(Cell::get), None);

        // `Err(V2Error)` writes code and text to `input.err`.
        unsafe {
            init_extension_v2(&raw mut input, DUCKDB_V2_API_VERSION, |_, _| {
                Err(V2Error::new(
                    DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_INPUT_INVALID,
                    "bad cfg",
                ))
            });
        }
        assert_eq!(
            LAST_CODE.with(Cell::get),
            Some(DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_INPUT_INVALID)
        );
        assert_eq!(
            LAST_TEXT.with(|t| t.borrow().clone()).as_deref(),
            Some("bad cfg")
        );

        // Panic in `register` is caught and written as `RUNTIME_INTERNAL`.
        unsafe {
            init_extension_v2(&raw mut input, DUCKDB_V2_API_VERSION, |_, _| {
                panic!("boom");
            });
        }
        assert_eq!(
            LAST_CODE.with(Cell::get),
            Some(DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_RUNTIME_INTERNAL)
        );
        let panic_text = LAST_TEXT.with(|t| t.borrow().clone());
        assert!(panic_text.is_some_and(|s| s.contains("boom")));
    }
}
