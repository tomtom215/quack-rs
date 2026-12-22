// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Static extension descriptor v2 matching `duckdb_static_extension.h`.
//!
//! Enables Rust extensions to export the
//! `duckdb_extension_<name>_describe(duckdb_extension_descriptor *descriptor)`
//! symbol required by `duckdb_register_static_extension` in `DuckDB` 2.0+.

use std::os::raw::{c_char, c_void};

/// Descriptor layout version defined by `DuckDB` 2.0's
/// `duckdb_static_extension.h`.
pub const DUCKDB_EXTENSION_DESCRIPTOR_VERSION: u32 = 2;

/// `#[repr(C)]` mirror of `struct duckdb_extension_descriptor` in
/// `duckdb_static_extension.h` (layout version 2).
///
/// `DuckDB` allocates and zero-fills this struct, sets `version`, `set_error`,
/// and `internal`, and passes it to `duckdb_extension_<name>_describe`.
#[repr(C)]
#[derive(Debug, Copy, Clone)]
pub struct DuckDbExtensionDescriptor {
    /// In: the highest layout version `DuckDB` supports.
    /// Out: the layout version filled by the describe function (never higher
    /// than the offered value).
    pub version: u32,
    /// Reports why the describe function refused. `DuckDB` copies the message.
    pub set_error: Option<unsafe extern "C" fn(*mut Self, *const c_char)>,
    /// `DuckDB`'s opaque state for `set_error`.
    pub internal: *mut c_void,
    /// Extension name (NUL-terminated C string; copied by `DuckDB`).
    pub name: *const c_char,
    /// Extension version (NUL-terminated C string; copied by `DuckDB`).
    pub extension_version: *const c_char,
    /// Target API version (e.g., `"v1.5.6"` for C API v1 or `"v2.0.0"` for
    /// C API v2).
    pub api_version: *const c_char,
    /// Optional C++ entry point (`void (*)(duckdb::ExtensionLoader &)`).
    pub entry_cpp: Option<unsafe extern "C" fn()>,
    /// Optional C API v1 entry point
    /// (`bool (*)(duckdb_extension_info, struct duckdb_extension_access *)`).
    pub entry_capi_v1: Option<unsafe extern "C" fn()>,
    /// Optional C API v2 entry point
    /// (`void (*)(struct duckdb_v2_extension_input *)`).
    pub entry_capi_v2: Option<unsafe extern "C" fn()>,
    /// Layout 2: optional database-open callback for non-extension capabilities
    /// (`void (*)(duckdb::DatabaseInstance &)`).
    pub database_callback: Option<unsafe extern "C" fn()>,
}

/// Signature of `duckdb_extension_<name>_describe` in
/// `duckdb_static_extension.h`. Returns `0` on success.
pub type DuckDbExtensionDescribeFn =
    unsafe extern "C" fn(descriptor: *mut DuckDbExtensionDescriptor) -> i32;

/// Exports a descriptor that explicitly refuses static registration.
///
/// Static hosts supply no `get_api` table. This SDK needs that table, so the
/// descriptor reports an error before the host can mark an inert extension
/// loaded. Use [`crate::v2_entry_point!`] and load a stamped shared library.
/// The invocation syntax is retained for existing callers.
#[macro_export]
macro_rules! static_extension_descriptor {
    (
        $describe_fn:ident,
        name = $name:expr,
        extension_version = $ext_ver:expr,
        entry_capi_v2 = $entry:path $(,)?
    ) => {
        /// Refuses static v2 dispatch before the host registers the extension.
        ///
        /// # Safety
        ///
        /// If non-null, `descriptor` must point to a writable, zero-initialised
        /// `duckdb_extension_descriptor` whose allocated size matches at least
        /// its initial `version` field (Layout 1: 9 pointer words; Layout 2: 10
        /// pointer words).
        #[unsafe(no_mangle)]
        pub unsafe extern "C" fn $describe_fn(
            descriptor: *mut $crate::v2::DuckDbExtensionDescriptor,
        ) -> i32 {
            if descriptor.is_null() {
                return 1;
            }
            // SAFETY: `descriptor` is non-null and its first field (`version`)
            // is initialised by DuckDB in every descriptor layout version.
            let offered = unsafe { (&raw const (*descriptor).version).read() };
            if offered == 0 {
                return 1;
            }
            // Type-check the original signature without evaluating user expressions.
            let _ = || {
                let _: &::core::ffi::CStr = $name;
                let _: &::core::ffi::CStr = $ext_ver;
            };
            let _: unsafe extern "C" fn(*mut $crate::v2::RawExtensionInput) = $entry;
            // SAFETY: both layouts provide set_error in their common prefix.
            // Do not form a reference spanning the longer layout.
            unsafe {
                if let Some(report) = (&raw const (*descriptor).set_error).read() {
                    report(descriptor, c"quack-rs requires get_api for v2 dispatch. Static linking is unsupported. LOAD a shared library instead.".as_ptr());
                }
            }
            1
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    const unsafe extern "C" fn dummy_v2_entry(_: *mut crate::v2::RawExtensionInput) {}

    crate::static_extension_descriptor!(
        test_static_describe,
        name = c"test_static_ext",
        extension_version = c"0.1.0",
        entry_capi_v2 = dummy_v2_entry,
    );

    #[test]
    fn descriptor_layout_matches_c_header() {
        // 1 u32 + padding + 9 pointers on 64-bit = 80 bytes (or 40 bytes on 32-bit).
        let ptr_size = core::mem::size_of::<*const c_void>();
        assert_eq!(
            core::mem::size_of::<DuckDbExtensionDescriptor>(),
            10 * ptr_size
        );
        assert_eq!(DUCKDB_EXTENSION_DESCRIPTOR_VERSION, 2);
    }

    /// Verifies under Miri that a Layout 1 (9-word) host buffer is read
    /// strictly within bounds without touching Layout 2's 10th word.
    #[test]
    fn static_descriptor_macro_safe_on_layout_v1_and_v2_hosts() {
        #[repr(C)]
        struct LayoutV1 {
            version: u32,
            set_error: Option<unsafe extern "C" fn(*mut DuckDbExtensionDescriptor, *const c_char)>,
            internal: *mut c_void,
            name: *const c_char,
            extension_version: *const c_char,
            api_version: *const c_char,
            entry_cpp: Option<unsafe extern "C" fn()>,
            entry_capi_v1: Option<unsafe extern "C" fn()>,
            entry_capi_v2: Option<unsafe extern "C" fn()>,
        }

        // The host receives the diagnostic without publishing an entry.
        unsafe extern "C" fn record(d: *mut DuckDbExtensionDescriptor, msg: *const c_char) {
            // SAFETY: this test supplies a full descriptor and a bool as user data.
            unsafe {
                *(*d).internal.cast::<bool>() = core::ffi::CStr::from_ptr(msg)
                    .to_bytes()
                    .windows(7)
                    .any(|part| part == b"get_api");
            }
        }

        // Null pointer is rejected cleanly.
        // SAFETY: null is handled by returning 1.
        assert_eq!(unsafe { test_static_describe(core::ptr::null_mut()) }, 1);

        // Layout 1 buffer (strictly 9 pointer words): Miri catches any OOB access
        // to the non-existent 10th word (`database_callback`).
        let mut v1 = LayoutV1 {
            version: 1,
            set_error: None,
            internal: core::ptr::null_mut(),
            name: core::ptr::null(),
            extension_version: core::ptr::null(),
            api_version: core::ptr::null(),
            entry_cpp: None,
            entry_capi_v1: None,
            entry_capi_v2: None,
        };
        // SAFETY: `v1` has the exact Layout 1 prefix and `version == 1`.
        let rc = unsafe { test_static_describe((&raw mut v1).cast::<DuckDbExtensionDescriptor>()) };
        assert_ne!(rc, 0);
        assert_eq!(v1.version, 1);
        assert!(v1.entry_capi_v2.is_none());
        assert!(v1.name.is_null());

        // Version 0 is rejected.
        v1.version = 0;
        // SAFETY: `v1` is valid and `version == 0` returns early.
        assert_eq!(
            unsafe { test_static_describe((&raw mut v1).cast::<DuckDbExtensionDescriptor>()) },
            1
        );

        let mut reported = false;
        let mut v2 = DuckDbExtensionDescriptor {
            version: DUCKDB_EXTENSION_DESCRIPTOR_VERSION,
            set_error: Some(record),
            internal: (&raw mut reported).cast(),
            name: core::ptr::null(),
            extension_version: core::ptr::null(),
            api_version: core::ptr::null(),
            entry_cpp: None,
            entry_capi_v1: None,
            entry_capi_v2: None,
            database_callback: None,
        };
        // SAFETY: `v2` is a full Layout 2 descriptor.
        assert_ne!(unsafe { test_static_describe(&raw mut v2) }, 0);
        assert!(reported);
        assert_eq!(v2.version, 2);
        assert!(v2.entry_capi_v2.is_none());
        assert!(v2.database_callback.is_none());
    }
}
