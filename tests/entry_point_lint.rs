// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! The documented registration closure, `|con| unsafe { register(con) }`,
//! compiles warning-free through both entry-point macros, and every exported
//! `*_callback!` macro compiles warning-free under `#![deny(warnings)]`,
//! `clippy::allow_attributes_without_reason`, and
//! `clippy::undocumented_unsafe_blocks`.
//!
//! The entry-point macros expand the closure inside their own `unsafe` block,
//! so the closure's `unsafe` used to warn as nested (`unused_unsafe`) and fail
//! an extension's `-D warnings` clippy run — the scaffold's generated CI runs
//! exactly that.

#![deny(warnings)]
#![allow(
    clippy::undocumented_unsafe_blocks,
    clippy::missing_const_for_fn,
    clippy::unnecessary_wraps,
    reason = "test stand-ins mirror real extension register signatures and FFI setup"
)]

use libduckdb_sys::duckdb_connection;
use quack_rs::error::ExtensionError;

/// Stands in for an extension's `register` function.
///
/// # Safety
///
/// `con` must be a live connection (never called here).
unsafe fn register(con: duckdb_connection) -> Result<(), ExtensionError> {
    let _ = con;
    Ok(())
}

/// Stands in for an `entry_point_v2!` registration function.
///
/// # Safety
///
/// `con` must wrap a live connection (never called here).
unsafe fn register_v2(con: &quack_rs::connection::Connection) -> Result<(), ExtensionError> {
    let _ = con;
    Ok(())
}

quack_rs::entry_point!(lint_check_init_c_api, |con| unsafe { register(con) });
quack_rs::entry_point_v2!(lint_check_v2_init_c_api, |con| unsafe { register_v2(con) });

#[test]
fn the_entry_point_macros_accept_an_unsafe_registration_closure_without_warnings() {
    // Compiling this file under `#![deny(warnings)]` is the test; the symbols
    // exist with the C ABI DuckDB looks them up by.
    let v1: unsafe extern "C" fn(_, _) -> bool = lint_check_init_c_api;
    let v2: unsafe extern "C" fn(_, _) -> bool = lint_check_v2_init_c_api;
    assert_ne!(v1 as usize, 0);
    assert_ne!(v2 as usize, 0);
}

#[deny(
    clippy::undocumented_unsafe_blocks,
    clippy::allow_attributes_without_reason
)]
#[allow(
    unsafe_op_in_unsafe_fn,
    reason = "simulates a downstream edition 2021 crate without unsafe_op_in_unsafe_fn"
)]
mod callback_macros {
    use quack_rs::error::ExtensionError;

    quack_rs::scalar_callback!(cb_scalar, |_info, _input, _output| {});
    quack_rs::table_scan_callback!(cb_table_scan, |_info, _output| {});
    quack_rs::table_bind_callback!(cb_table_bind, |_info| {});
    quack_rs::table_init_callback!(cb_table_init, |_info| {});
    quack_rs::aggregate_update_callback!(cb_agg_update, |_info, _input, _states| {});
    quack_rs::aggregate_combine_callback!(cb_agg_combine, |_info, _src, _dst, _count| {});
    quack_rs::aggregate_finalize_callback!(
        cb_agg_finalize,
        |_info, _src, _res, _count, _offset| {}
    );
    quack_rs::aggregate_destroy_callback!(cb_agg_destroy, |_states, _count| {});
    quack_rs::cast_callback!(cb_cast, |_info, _count, _input, _output| { true });
    quack_rs::cast_callback_result!(cb_cast_result, |_info, count, _input, _output| {
        if count == 0 {
            return Err(ExtensionError::new("empty"));
        }
        Ok(())
    });
    quack_rs::cast_callback_result!(cb_cast_result_typed, |_info,
                                                           count,
                                                           _input,
                                                           _output|
     -> Result<(), ExtensionError> {
        if count == 0 {
            return Err(ExtensionError::new("empty"));
        }
        Ok(())
    });
    quack_rs::replacement_scan_callback!(cb_replacement_scan, |_info, _table, _data| {});

    #[cfg(feature = "duckdb-1-5")]
    quack_rs::scalar_bind_callback!(cb_scalar_bind, |_info| {});
    #[cfg(feature = "duckdb-1-5")]
    quack_rs::scalar_init_callback!(cb_scalar_init, |_info| {});
    #[cfg(feature = "duckdb-1-5")]
    quack_rs::copy_bind_callback!(cb_copy_bind, |_info| {});
    #[cfg(feature = "duckdb-1-5")]
    quack_rs::copy_global_init_callback!(cb_copy_global_init, |_info| {});
    #[cfg(feature = "duckdb-1-5")]
    quack_rs::copy_finalize_callback!(cb_copy_finalize, |_info| {});
    #[cfg(feature = "duckdb-1-5")]
    quack_rs::copy_sink_callback!(cb_copy_sink, |_info, _chunk| {});

    #[test]
    fn all_callback_macros_compile_without_warnings() {
        let ptrs: [*const (); 12] = [
            cb_scalar as *const (),
            cb_table_scan as *const (),
            cb_table_bind as *const (),
            cb_table_init as *const (),
            cb_agg_update as *const (),
            cb_agg_combine as *const (),
            cb_agg_finalize as *const (),
            cb_agg_destroy as *const (),
            cb_cast as *const (),
            cb_cast_result as *const (),
            cb_cast_result_typed as *const (),
            cb_replacement_scan as *const (),
        ];
        assert!(ptrs.iter().all(|p| !p.is_null()));

        #[cfg(feature = "duckdb-1-5")]
        {
            let v15_ptrs: [*const (); 6] = [
                cb_scalar_bind as *const (),
                cb_scalar_init as *const (),
                cb_copy_bind as *const (),
                cb_copy_global_init as *const (),
                cb_copy_finalize as *const (),
                cb_copy_sink as *const (),
            ];
            assert!(v15_ptrs.iter().all(|p| !p.is_null()));
        }
    }
}
