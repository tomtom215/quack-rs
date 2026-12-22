// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Self-contained `DuckDB` 2.0.1 C API v2 ABI definitions and dispatch table.
//!
//! Defining the minimal C API v2 types (`duckdb_v2.h` / `duckdb_extension_v2.h`)
//! and atomic dispatch slots directly inside `quack-rs` keeps `Cargo.toml` free
//! of a hard `libduckdb-sys/loadable-extension-v2` feature edge, so resolving
//! `libduckdb-sys` down to `1.4.4` (which predates that feature) continues to
//! work cleanly while `capi-v2-unstable` loads against `DuckDB` 2.0.1 LTS.

#![allow(
    non_camel_case_types,
    reason = "matches DuckDB C API v2 type and enum names in duckdb_v2.h"
)]
#![allow(
    clippy::enum_variant_names,
    reason = "enum variant names match DuckDB C API v2 constants in duckdb_v2.h"
)]
#![allow(
    clippy::used_underscore_items,
    reason = "opaque C ABI handle structs mirror duckdb_v2.h bindgen names"
)]

use std::ffi::{c_char, c_void};
use std::sync::atomic::{AtomicPtr, Ordering};

/// `DuckDB` unsigned index / length type (`idx_t`).
pub type idx_t = u64;

/// Opaque marker type for `duckdb_v2_extension_handle`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct _duckdb_extension_info {
    _unused: [u8; 0],
}

/// Borrowed raw `DuckDB` C API v2 extension handle.
pub type duckdb_v2_extension_handle = *mut _duckdb_extension_info;

/// Opaque wrapper struct for `duckdb_v2_context_handle`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct _duckdb_v2_context {
    /// Internal `DuckDB` C++ pointer.
    pub internal_ptr: *mut c_void,
}

/// Borrowed raw `DuckDB` C API v2 client context handle.
pub type duckdb_v2_context_handle = *mut _duckdb_v2_context;

/// Opaque wrapper struct for `duckdb_v2_factory_handle`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct _duckdb_v2_factory {
    /// Internal `DuckDB` C++ pointer.
    pub internal_ptr: *mut c_void,
}

/// Borrowed raw `DuckDB` C API v2 factory handle.
pub type duckdb_v2_factory_handle = *mut _duckdb_v2_factory;

/// Opaque wrapper struct for `duckdb_v2_error_info_handle`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct _duckdb_v2_error_info {
    /// Internal `DuckDB` C++ pointer.
    pub internal_ptr: *mut c_void,
}

/// Raw `DuckDB` C API v2 error-info handle.
pub type duckdb_v2_error_info_handle = *mut _duckdb_v2_error_info;

/// Borrowed, length-delimited string view (`duckdb_v2_str` in `duckdb_v2.h`).
///
/// `{ ptr: null(), len: 0 }` is the canonical empty view.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct duckdb_v2_str {
    /// Pointer to `len` character bytes (not guaranteed NUL-terminated).
    pub ptr: *const c_char,
    /// Byte length of the string view.
    pub len: idx_t,
}

/// Function pointer type of `duckdb_v2_extension_input::get_api`.
pub type duckdb_v2_extension_get_api_fn = Option<
    unsafe extern "C" fn(
        extension: duckdb_v2_extension_handle,
        version: *const c_char,
    ) -> *const c_void,
>;

/// Single argument passed by `DuckDB` 2.0 to `<name>_init_c_api_v2`
/// (`struct duckdb_v2_extension_input` in `duckdb_extension_v2.h`).
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct duckdb_v2_extension_input {
    /// Fetches the versioned `duckdb_ext_api_v2` function-pointer table
    /// (`NULL` for statically linked extensions).
    pub get_api: duckdb_v2_extension_get_api_fn,
    /// Borrowed extension handle passed to `get_api` and registration APIs.
    pub extension: duckdb_v2_extension_handle,
    /// Borrowed client context handle with an active transaction.
    pub context: duckdb_v2_context_handle,
    /// Borrowed live error slot owned by `DuckDB` (never destroy it).
    pub err: *mut duckdb_v2_error_info_handle,
}

/// Error codes returned by `DuckDB` C API v2 functions (`DUCKDB_V2_ERROR` in
/// `duckdb_v2.h`).
#[repr(u32)]
#[non_exhaustive]
#[derive(Debug, Copy, Clone, Hash, PartialEq, Eq)]
pub enum DUCKDB_V2_ERROR {
    /// Success.
    DUCKDB_V2_ERROR_NONE = 0,
    /// Generic API error.
    DUCKDB_V2_ERROR_API = 1,
    /// The specified file could not be found.
    DUCKDB_V2_ERROR_IO_FILE_NOT_FOUND = 1001,
    /// Failed to read from the storage device.
    DUCKDB_V2_ERROR_IO_READ_FAILURE = 1002,
    /// Unexpected end of file reached.
    DUCKDB_V2_ERROR_IO_EOF = 1003,
    /// A generic I/O error occurred while reading or writing data.
    DUCKDB_V2_ERROR_IO_GENERAL = 1004,
    /// A network-level failure occurred during an I/O operation.
    DUCKDB_V2_ERROR_IO_NETWORK = 1005,
    /// An HTTP request issued by the database failed.
    DUCKDB_V2_ERROR_IO_HTTP = 1006,
    /// General invalid input error.
    DUCKDB_V2_ERROR_INPUT_INVALID = 2001,
    /// A specific function parameter is malformed.
    DUCKDB_V2_ERROR_INPUT_PARAMETER_INVALID = 2002,
    /// A provided value is outside the acceptable range.
    DUCKDB_V2_ERROR_INPUT_OUT_OF_RANGE = 2003,
    /// An object exceeded its maximum permitted size.
    DUCKDB_V2_ERROR_INPUT_OBJECT_SIZE = 2004,
    /// Requested metadata is deferred until the statement is stepped.
    DUCKDB_V2_ERROR_INPUT_METADATA_DEFERRED = 2005,
    /// The requested resource is already in use.
    DUCKDB_V2_ERROR_RESOURCE_IN_USE = 3001,
    /// An allocation failed because the system ran out of memory.
    DUCKDB_V2_ERROR_RESOURCE_OUT_OF_MEMORY = 3002,
    /// A connection-level failure occurred.
    DUCKDB_V2_ERROR_RESOURCE_CONNECTION = 3003,
    /// An unresolved dependency prevented the operation.
    DUCKDB_V2_ERROR_RESOURCE_DEPENDENCY = 3004,
    /// An extension required by the operation is not loaded.
    DUCKDB_V2_ERROR_RESOURCE_MISSING_EXTENSION = 3005,
    /// Autoloading an extension failed.
    DUCKDB_V2_ERROR_RESOURCE_AUTOLOAD = 3006,
    /// A value could not be converted to the requested type.
    DUCKDB_V2_ERROR_TYPE_CONVERSION = 4001,
    /// An unknown or unsupported type was encountered.
    DUCKDB_V2_ERROR_TYPE_UNKNOWN = 4002,
    /// A type was used in a context where it is not valid.
    DUCKDB_V2_ERROR_TYPE_INVALID = 4003,
    /// Two values or expressions have incompatible types.
    DUCKDB_V2_ERROR_TYPE_MISMATCH = 4004,
    /// A decimal value is out of range or otherwise invalid.
    DUCKDB_V2_ERROR_TYPE_DECIMAL = 4005,
    /// Division by zero was attempted.
    DUCKDB_V2_ERROR_TYPE_DIVIDE_BY_ZERO = 4006,
    /// The query could not be parsed.
    DUCKDB_V2_ERROR_QUERY_PARSER = 5001,
    /// The query contains a syntax error.
    DUCKDB_V2_ERROR_QUERY_SYNTAX = 5002,
    /// Binding the query against the catalog failed.
    DUCKDB_V2_ERROR_QUERY_BINDER = 5003,
    /// The query could not be translated into a logical plan.
    DUCKDB_V2_ERROR_QUERY_PLANNER = 5004,
    /// An error occurred during query optimization.
    DUCKDB_V2_ERROR_QUERY_OPTIMIZER = 5005,
    /// An expression in the query is invalid or could not be evaluated.
    DUCKDB_V2_ERROR_QUERY_EXPRESSION = 5006,
    /// An error occurred while executing the physical plan.
    DUCKDB_V2_ERROR_QUERY_EXECUTOR = 5007,
    /// The task scheduler reported an error while running the query.
    DUCKDB_V2_ERROR_QUERY_SCHEDULER = 5008,
    /// The requested feature or operation is not implemented.
    DUCKDB_V2_ERROR_QUERY_NOT_IMPLEMENTED = 5009,
    /// A prepared-statement parameter has not been bound to a value.
    DUCKDB_V2_ERROR_QUERY_PARAMETER_NOT_RESOLVED = 5010,
    /// A prepared-statement parameter was used where it is not allowed.
    DUCKDB_V2_ERROR_QUERY_PARAMETER_NOT_ALLOWED = 5011,
    /// A catalog operation failed.
    DUCKDB_V2_ERROR_DATABASE_CATALOG = 6001,
    /// A transaction-level error occurred.
    DUCKDB_V2_ERROR_DATABASE_TRANSACTION = 6002,
    /// A constraint was violated.
    DUCKDB_V2_ERROR_DATABASE_CONSTRAINT = 6003,
    /// An index operation failed.
    DUCKDB_V2_ERROR_DATABASE_INDEX = 6004,
    /// A sequence operation failed.
    DUCKDB_V2_ERROR_DATABASE_SEQUENCE = 6005,
    /// An error related to catalog statistics occurred.
    DUCKDB_V2_ERROR_DATABASE_STATISTICS = 6006,
    /// Serializing or deserializing a database object failed.
    DUCKDB_V2_ERROR_DATABASE_SERIALIZATION = 6007,
    /// A settings-related error occurred.
    DUCKDB_V2_ERROR_CONFIGURATION_SETTINGS = 7001,
    /// The database configuration is invalid.
    DUCKDB_V2_ERROR_CONFIGURATION_INVALID = 7002,
    /// The operation is not permitted under the current configuration.
    DUCKDB_V2_ERROR_CONFIGURATION_PERMISSION = 7003,
    /// An internal invariant was violated.
    DUCKDB_V2_ERROR_RUNTIME_INTERNAL = 8001,
    /// A fatal error occurred; the database is no longer usable.
    DUCKDB_V2_ERROR_RUNTIME_FATAL = 8002,
    /// The operation was interrupted.
    DUCKDB_V2_ERROR_RUNTIME_INTERRUPT = 8003,
    /// A required pointer was unexpectedly null.
    DUCKDB_V2_ERROR_RUNTIME_NULL_POINTER = 8004,
    /// Enum sentinel forcing 32-bit width (`INT32_MAX`).
    DUCKDB_V2_ERROR_MAX_ENUM = 2_147_483_647,
}

// ─── DuckDB 2.0.1 `struct duckdb_ext_api_v2` slot indices (641 total slots) ──

/// Slot index of `duckdb_v2_error_info_destroy` in `struct duckdb_ext_api_v2`.
pub(super) const SLOT_ERROR_INFO_DESTROY: usize = 53;
/// Slot index of `duckdb_v2_error_info_get_code` in `struct duckdb_ext_api_v2`.
pub(super) const SLOT_ERROR_INFO_GET_CODE: usize = 54;
/// Slot index of `duckdb_v2_error_info_get_raw_text` in `struct duckdb_ext_api_v2`.
pub(super) const SLOT_ERROR_INFO_GET_RAW_TEXT: usize = 55;
/// Slot index of `duckdb_v2_error_info_get_text` in `struct duckdb_ext_api_v2`.
pub(super) const SLOT_ERROR_INFO_GET_TEXT: usize = 56;
/// Slot index of `duckdb_v2_error_info_set_code` in `struct duckdb_ext_api_v2`.
pub(super) const SLOT_ERROR_INFO_SET_CODE: usize = 57;
/// Slot index of `duckdb_v2_error_info_set_text` in `struct duckdb_ext_api_v2`.
pub(super) const SLOT_ERROR_INFO_SET_TEXT: usize = 58;
/// Slot index of `duckdb_v2_library_version` in `struct duckdb_ext_api_v2`.
pub(super) const SLOT_LIBRARY_VERSION: usize = 68;
/// Slot index of `duckdb_v2_context_get_factory` in `struct duckdb_ext_api_v2`.
pub(super) const SLOT_CONTEXT_GET_FACTORY: usize = 551;

static ERROR_INFO_DESTROY: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static ERROR_INFO_GET_CODE: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static ERROR_INFO_GET_RAW_TEXT: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static ERROR_INFO_GET_TEXT: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static ERROR_INFO_SET_CODE: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static ERROR_INFO_SET_TEXT: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static LIBRARY_VERSION: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static CONTEXT_GET_FACTORY: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());

/// Reads slot 0 of `table` (`*const duckdb_ext_api_v2`) as an engine-image
/// identity address (or `0` if slot 0 is null).
///
/// # Safety
///
/// `table` must be a non-null, pointer-aligned pointer to at least one
/// function-pointer slot of `duckdb_ext_api_v2`.
pub(super) unsafe fn slot0_addr(table: *const c_void) -> usize {
    // SAFETY: `table` points to at least one function-pointer word per contract.
    let slot0 = unsafe { table.cast::<*const ()>().read() };
    slot0.addr()
}

/// Reports an identity mismatch without publishing any slot from this image.
///
/// # Safety
///
/// `table` must be the successful result of this caller's `get_api`, and
/// `err` its borrowed error slot. Neither may be retained.
pub(super) unsafe fn refuse_second_image(
    table: *const c_void,
    err: *mut duckdb_v2_error_info_handle,
) {
    type SetCode =
        unsafe extern "C" fn(duckdb_v2_error_info_handle, DUCKDB_V2_ERROR) -> DUCKDB_V2_ERROR;
    type SetText =
        unsafe extern "C" fn(duckdb_v2_error_info_handle, *const duckdb_v2_str) -> DUCKDB_V2_ERROR;
    // SAFETY: the caller supplies the live host slot and matching table.
    // Slots 57 and 58 have the signatures above in duckdb_extension_v2.h.
    unsafe {
        if err.is_null() || (*err).is_null() {
            return;
        }
        let slots = table.cast::<*const ()>();
        let set_code = slots.add(SLOT_ERROR_INFO_SET_CODE).cast::<SetCode>().read();
        let set_text = slots.add(SLOT_ERROR_INFO_SET_TEXT).cast::<SetText>().read();
        let text = super::v2_str_from_rust(
            "quack-rs v2 is already bound to a different DuckDB library image",
        );
        set_code(*err, DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_API);
        set_text(*err, &raw const text);
    }
}

/// Copies a single function pointer from slot `slot` of `table` into `target`
/// when non-null.
///
/// # Safety
///
/// `table` must point to a `duckdb_ext_api_v2` struct holding at least
/// `slot + 1` function-pointer slots.
unsafe fn store_slot(table: *const *const (), slot: usize, target: &AtomicPtr<()>) {
    // SAFETY: `table` holds at least `slot + 1` pointer words per caller contract.
    let ptr = unsafe { table.add(slot).read() };
    if !ptr.is_null() {
        target.store(ptr.cast_mut(), Ordering::Release);
    }
}

/// Populates the internal C API v2 dispatch table from `table` (returned by
/// `input.get_api` for `"v2.0.0"` on `DuckDB` 2.0.1).
///
/// # Safety
///
/// `table` must be a non-null pointer to a valid `DuckDB` 2.0.1
/// `duckdb_ext_api_v2` struct (at least `SLOT_CONTEXT_GET_FACTORY + 1` slots).
pub(super) unsafe fn load_v2_table(table: *const c_void) {
    let s = table.cast::<*const ()>();
    // SAFETY: `table` points to a full `DuckDB` 2.0.1 `duckdb_ext_api_v2` table
    // covering every slot index up to `SLOT_CONTEXT_GET_FACTORY` (551).
    unsafe {
        store_slot(s, SLOT_ERROR_INFO_DESTROY, &ERROR_INFO_DESTROY);
        store_slot(s, SLOT_ERROR_INFO_GET_CODE, &ERROR_INFO_GET_CODE);
        store_slot(s, SLOT_ERROR_INFO_GET_RAW_TEXT, &ERROR_INFO_GET_RAW_TEXT);
        store_slot(s, SLOT_ERROR_INFO_GET_TEXT, &ERROR_INFO_GET_TEXT);
        store_slot(s, SLOT_ERROR_INFO_SET_CODE, &ERROR_INFO_SET_CODE);
        store_slot(s, SLOT_ERROR_INFO_SET_TEXT, &ERROR_INFO_SET_TEXT);
        store_slot(s, SLOT_LIBRARY_VERSION, &LIBRARY_VERSION);
        store_slot(s, SLOT_CONTEXT_GET_FACTORY, &CONTEXT_GET_FACTORY);
    }
}

/// Dispatches `duckdb_v2_error_info_destroy` (slot 53).
///
/// # Safety
///
/// The V2 dispatch table must be initialised and `info` must point to an owned
/// `duckdb_v2_error_info_handle`.
pub(super) unsafe fn duckdb_v2_error_info_destroy(
    info: *mut duckdb_v2_error_info_handle,
) -> DUCKDB_V2_ERROR {
    let ptr = ERROR_INFO_DESTROY.load(Ordering::Acquire);
    assert!(
        !ptr.is_null(),
        "DuckDB C API v2 dispatch table is not initialised"
    );
    // SAFETY: `ptr` was stored from `duckdb_ext_api_v2` slot 53.
    let fun = unsafe {
        core::mem::transmute::<
            *mut (),
            unsafe extern "C" fn(*mut duckdb_v2_error_info_handle) -> DUCKDB_V2_ERROR,
        >(ptr)
    };
    // SAFETY: forwarded from caller's contract.
    unsafe { fun(info) }
}

/// Dispatches `duckdb_v2_error_info_get_code` (slot 54).
///
/// # Safety
///
/// The V2 dispatch table must be initialised and pointers must be valid.
pub(super) unsafe fn duckdb_v2_error_info_get_code(
    info: duckdb_v2_error_info_handle,
    out_code: *mut DUCKDB_V2_ERROR,
) -> DUCKDB_V2_ERROR {
    let ptr = ERROR_INFO_GET_CODE.load(Ordering::Acquire);
    assert!(
        !ptr.is_null(),
        "DuckDB C API v2 dispatch table is not initialised"
    );
    // SAFETY: `ptr` was stored from `duckdb_ext_api_v2` slot 54.
    let fun = unsafe {
        core::mem::transmute::<
            *mut (),
            unsafe extern "C" fn(
                duckdb_v2_error_info_handle,
                *mut DUCKDB_V2_ERROR,
            ) -> DUCKDB_V2_ERROR,
        >(ptr)
    };
    // SAFETY: forwarded from caller's contract.
    unsafe { fun(info, out_code) }
}

/// Dispatches `duckdb_v2_error_info_get_raw_text` (slot 55).
///
/// # Safety
///
/// The V2 dispatch table must be initialised and pointers must be valid.
pub(super) unsafe fn duckdb_v2_error_info_get_raw_text(
    info: duckdb_v2_error_info_handle,
    out_raw_text: *mut duckdb_v2_str,
) -> DUCKDB_V2_ERROR {
    let ptr = ERROR_INFO_GET_RAW_TEXT.load(Ordering::Acquire);
    assert!(
        !ptr.is_null(),
        "DuckDB C API v2 dispatch table is not initialised"
    );
    // SAFETY: `ptr` was stored from `duckdb_ext_api_v2` slot 55.
    let fun = unsafe {
        core::mem::transmute::<
            *mut (),
            unsafe extern "C" fn(
                duckdb_v2_error_info_handle,
                *mut duckdb_v2_str,
            ) -> DUCKDB_V2_ERROR,
        >(ptr)
    };
    // SAFETY: forwarded from caller's contract.
    unsafe { fun(info, out_raw_text) }
}

/// Dispatches `duckdb_v2_error_info_get_text` (slot 56).
///
/// # Safety
///
/// The V2 dispatch table must be initialised and pointers must be valid.
pub(super) unsafe fn duckdb_v2_error_info_get_text(
    info: duckdb_v2_error_info_handle,
    out_text: *mut duckdb_v2_str,
) -> DUCKDB_V2_ERROR {
    let ptr = ERROR_INFO_GET_TEXT.load(Ordering::Acquire);
    assert!(
        !ptr.is_null(),
        "DuckDB C API v2 dispatch table is not initialised"
    );
    // SAFETY: `ptr` was stored from `duckdb_ext_api_v2` slot 56.
    let fun = unsafe {
        core::mem::transmute::<
            *mut (),
            unsafe extern "C" fn(
                duckdb_v2_error_info_handle,
                *mut duckdb_v2_str,
            ) -> DUCKDB_V2_ERROR,
        >(ptr)
    };
    // SAFETY: forwarded from caller's contract.
    unsafe { fun(info, out_text) }
}

/// Dispatches `duckdb_v2_error_info_set_code` (slot 57).
///
/// # Safety
///
/// The V2 dispatch table must be initialised and `info` must be valid.
pub(super) unsafe fn duckdb_v2_error_info_set_code(
    info: duckdb_v2_error_info_handle,
    code: DUCKDB_V2_ERROR,
) -> DUCKDB_V2_ERROR {
    let ptr = ERROR_INFO_SET_CODE.load(Ordering::Acquire);
    assert!(
        !ptr.is_null(),
        "DuckDB C API v2 dispatch table is not initialised"
    );
    // SAFETY: `ptr` was stored from `duckdb_ext_api_v2` slot 57.
    let fun = unsafe {
        core::mem::transmute::<
            *mut (),
            unsafe extern "C" fn(duckdb_v2_error_info_handle, DUCKDB_V2_ERROR) -> DUCKDB_V2_ERROR,
        >(ptr)
    };
    // SAFETY: forwarded from caller's contract.
    unsafe { fun(info, code) }
}

/// Dispatches `duckdb_v2_error_info_set_text` (slot 58).
///
/// # Safety
///
/// The V2 dispatch table must be initialised and pointers must be valid.
pub(super) unsafe fn duckdb_v2_error_info_set_text(
    info: duckdb_v2_error_info_handle,
    text: *const duckdb_v2_str,
) -> DUCKDB_V2_ERROR {
    let ptr = ERROR_INFO_SET_TEXT.load(Ordering::Acquire);
    assert!(
        !ptr.is_null(),
        "DuckDB C API v2 dispatch table is not initialised"
    );
    // SAFETY: `ptr` was stored from `duckdb_ext_api_v2` slot 58.
    let fun = unsafe {
        core::mem::transmute::<
            *mut (),
            unsafe extern "C" fn(
                duckdb_v2_error_info_handle,
                *const duckdb_v2_str,
            ) -> DUCKDB_V2_ERROR,
        >(ptr)
    };
    // SAFETY: forwarded from caller's contract.
    unsafe { fun(info, text) }
}

/// Dispatches `duckdb_v2_library_version` (slot 68).
///
/// # Safety
///
/// The V2 dispatch table must be initialised and out-pointers must be valid.
pub(super) unsafe fn duckdb_v2_library_version(
    out_version: *mut duckdb_v2_str,
    err: *mut duckdb_v2_error_info_handle,
) -> DUCKDB_V2_ERROR {
    let ptr = LIBRARY_VERSION.load(Ordering::Acquire);
    assert!(
        !ptr.is_null(),
        "DuckDB C API v2 dispatch table is not initialised"
    );
    // SAFETY: `ptr` was stored from `duckdb_ext_api_v2` slot 68.
    let fun = unsafe {
        core::mem::transmute::<
            *mut (),
            unsafe extern "C" fn(
                *mut duckdb_v2_str,
                *mut duckdb_v2_error_info_handle,
            ) -> DUCKDB_V2_ERROR,
        >(ptr)
    };
    // SAFETY: forwarded from caller's contract.
    unsafe { fun(out_version, err) }
}

/// Dispatches `duckdb_v2_context_get_factory` (slot 551).
///
/// # Safety
///
/// The V2 dispatch table must be initialised and pointers must be valid.
pub(super) unsafe fn duckdb_v2_context_get_factory(
    context: duckdb_v2_context_handle,
    out_factory: *mut duckdb_v2_factory_handle,
    err: *mut duckdb_v2_error_info_handle,
) -> DUCKDB_V2_ERROR {
    let ptr = CONTEXT_GET_FACTORY.load(Ordering::Acquire);
    assert!(
        !ptr.is_null(),
        "DuckDB C API v2 dispatch table is not initialised"
    );
    // SAFETY: `ptr` was stored from `duckdb_ext_api_v2` slot 551.
    let fun = unsafe {
        core::mem::transmute::<
            *mut (),
            unsafe extern "C" fn(
                duckdb_v2_context_handle,
                *mut duckdb_v2_factory_handle,
                *mut duckdb_v2_error_info_handle,
            ) -> DUCKDB_V2_ERROR,
        >(ptr)
    };
    // SAFETY: forwarded from caller's contract.
    unsafe { fun(context, out_factory, err) }
}

#[cfg(test)]
pub(super) mod test_support {
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use super::*;

    /// Serializes mock dispatch-table tests across `v2::*` modules and restores
    /// the original static function pointers on drop.
    static TEST_DISPATCH_LOCK: Mutex<()> = Mutex::new(());

    pub struct DispatchTestGuard {
        _lock: MutexGuard<'static, ()>,
        saved: [*mut (); 8],
    }

    impl DispatchTestGuard {
        pub fn lock_and_install(table: &[*const (); 552]) -> Self {
            let lock = TEST_DISPATCH_LOCK
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let saved = [
                ERROR_INFO_DESTROY.load(Ordering::Acquire),
                ERROR_INFO_GET_CODE.load(Ordering::Acquire),
                ERROR_INFO_GET_RAW_TEXT.load(Ordering::Acquire),
                ERROR_INFO_GET_TEXT.load(Ordering::Acquire),
                ERROR_INFO_SET_CODE.load(Ordering::Acquire),
                ERROR_INFO_SET_TEXT.load(Ordering::Acquire),
                LIBRARY_VERSION.load(Ordering::Acquire),
                CONTEXT_GET_FACTORY.load(Ordering::Acquire),
            ];
            let guard = Self { _lock: lock, saved };
            // SAFETY: `table` has 552 slots (`0..=551`).
            unsafe { load_v2_table(table.as_ptr().cast::<c_void>()) };
            guard
        }
    }

    impl Drop for DispatchTestGuard {
        fn drop(&mut self) {
            ERROR_INFO_DESTROY.store(self.saved[0], Ordering::Release);
            ERROR_INFO_GET_CODE.store(self.saved[1], Ordering::Release);
            ERROR_INFO_GET_RAW_TEXT.store(self.saved[2], Ordering::Release);
            ERROR_INFO_GET_TEXT.store(self.saved[3], Ordering::Release);
            ERROR_INFO_SET_CODE.store(self.saved[4], Ordering::Release);
            ERROR_INFO_SET_TEXT.store(self.saved[5], Ordering::Release);
            LIBRARY_VERSION.store(self.saved[6], Ordering::Release);
            CONTEXT_GET_FACTORY.store(self.saved[7], Ordering::Release);
        }
    }

    #[test]
    fn slot0_addr_and_mock_table_dispatch() {
        const unsafe extern "C" fn mock_slot0() {}
        unsafe extern "C" fn mock_destroy(
            info: *mut duckdb_v2_error_info_handle,
        ) -> DUCKDB_V2_ERROR {
            unsafe { *info = std::ptr::null_mut() };
            DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE
        }

        let mut table = [std::ptr::null::<()>(); 552];
        let s0: unsafe extern "C" fn() = mock_slot0;
        let s0_ptr = s0 as *const ();
        let destroy_fn: unsafe extern "C" fn(*mut duckdb_v2_error_info_handle) -> DUCKDB_V2_ERROR =
            mock_destroy;
        table[0] = s0_ptr;
        table[SLOT_ERROR_INFO_DESTROY] = destroy_fn as *const ();

        let got_slot0 = unsafe { slot0_addr(table.as_ptr().cast::<c_void>()) };
        assert_eq!(got_slot0, s0_ptr.addr());
        assert_ne!(got_slot0, 0);
        assert_ne!(got_slot0, 1);

        let _guard = DispatchTestGuard::lock_and_install(&table);
        let mut dummy = _duckdb_v2_error_info {
            internal_ptr: std::ptr::null_mut(),
        };
        let mut handle: duckdb_v2_error_info_handle = &raw mut dummy;
        let rc = unsafe { duckdb_v2_error_info_destroy(&raw mut handle) };
        assert_eq!(rc, DUCKDB_V2_ERROR::DUCKDB_V2_ERROR_NONE);
        assert!(handle.is_null());
    }
}
