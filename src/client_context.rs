// SPDX-License-Identifier: MIT
// Copyright 2026 Tom F. <https://github.com/tomtom215/>
// My way of giving something small back to the open source community
// and encouraging more Rust development!

//! Client context access (`DuckDB` 1.5.0+).
//!
//! The client context provides access to the connection's catalog, configuration
//! options, file system, and connection ID from within registered function
//! callbacks (scalar, table, aggregate, etc.).
//!
//! # Obtaining a `ClientContext`
//!
//! Use [`ClientContext::from_connection`] from within an extension entry point,
//! or obtain one from a callback via the `duckdb_*_get_client_context` family
//! of C API functions.

use std::ffi::CStr;

use libduckdb_sys::{
    duckdb_client_context, duckdb_client_context_get_catalog,
    duckdb_client_context_get_config_option, duckdb_client_context_get_connection_id,
    duckdb_config_option_scope, duckdb_connection, duckdb_connection_get_client_context,
    duckdb_destroy_client_context,
};

use crate::catalog::Catalog;
use crate::config_option::ConfigOptionScope;
use crate::error::ExtensionError;
use crate::value::Value;

/// RAII wrapper for a `duckdb_client_context`.
///
/// Provides access to the connection's catalog, configuration, and file system.
/// Automatically destroyed when dropped.
///
/// # Lifetime
///
/// The handle does **not** keep the connection alive. `DuckDB`'s
/// `CClientContextWrapper` holds a plain reference to the `ClientContext` the
/// connection owns (`src/include/duckdb/main/capi/capi_internal.hpp`), so a
/// `ClientContext` — and a [`FileSystem`][crate::file_system::FileSystem]
/// borrowed from it — must not be used after that connection is closed.
/// Every constructor is `unsafe` and states this in its `# Safety` section.
///
/// # Threads
///
/// A `ClientContext` is **neither [`Send`] nor [`Sync`]**: it wraps a
/// non-owning reference to the connection's `duckdb::ClientContext`, and
/// `from_connection` does not require exclusive access to the connection.
/// Moving a context to another thread while the connection is still used on
/// the original thread can race on mutable connection state (such as
/// `ClientConfig::set_variables`). Keep each `ClientContext` on the thread
/// that obtained it:
///
/// ```rust,compile_fail
/// fn assert_send<T: Send>() {}
/// assert_send::<quack_rs::client_context::ClientContext>();
/// ```
///
/// ```rust,compile_fail
/// fn assert_sync<T: Sync>() {}
/// assert_sync::<quack_rs::client_context::ClientContext>();
/// ```
pub struct ClientContext {
    ctx: duckdb_client_context,
}

impl ClientContext {
    /// Obtain a client context from a `duckdb_connection`.
    ///
    /// # Errors
    ///
    /// Returns `ExtensionError` if the context cannot be obtained.
    ///
    /// # Safety
    ///
    /// `con` must be a valid, open `duckdb_connection`, and must stay open for
    /// as long as the returned context (or anything borrowed from it) is used
    /// — see [Lifetime](Self#lifetime).
    pub unsafe fn from_connection(con: duckdb_connection) -> Result<Self, ExtensionError> {
        let mut ctx: duckdb_client_context = core::ptr::null_mut();
        // SAFETY: con is valid per caller's contract.
        unsafe { duckdb_connection_get_client_context(con, &raw mut ctx) };
        if ctx.is_null() {
            return Err(ExtensionError::new(
                "failed to obtain client context from connection",
            ));
        }
        Ok(Self { ctx })
    }

    /// Wrap a raw `duckdb_client_context` handle.
    ///
    /// # Safety
    ///
    /// `ctx` must be a valid, non-null `duckdb_client_context` that nothing
    /// else destroys, and the connection it belongs to must stay open for as
    /// long as the returned value is used — see [Lifetime](Self#lifetime).
    pub const unsafe fn from_raw(ctx: duckdb_client_context) -> Self {
        Self { ctx }
    }

    /// Returns the raw handle.
    #[must_use]
    pub const fn as_raw(&self) -> duckdb_client_context {
        self.ctx
    }

    /// Retrieves a database catalog by name.
    ///
    /// Returns `None` when there is no such catalog — and in two cases that are
    /// easy to mistake for one:
    ///
    /// - **`name` is empty.** `duckdb_client_context_get_catalog` rejects that
    ///   outright (`strlen(name) == 0` is an explicit early return); it is not
    ///   a way to ask for "the default". The catalog of an in-memory database
    ///   is named `memory`; a file database's is the file's stem.
    /// - **No transaction is active.** `DuckDB` checks
    ///   `transaction.HasActiveTransaction()` and returns null otherwise, so
    ///   this works inside a function callback but not on an idle
    ///   auto-commit connection.
    ///
    /// # Safety
    ///
    /// Must be called from within an active transaction context.
    pub unsafe fn catalog(&self, name: &CStr) -> Option<Catalog> {
        // SAFETY: self.ctx is valid, caller ensures active transaction.
        let catalog = unsafe { duckdb_client_context_get_catalog(self.ctx, name.as_ptr()) };
        if catalog.is_null() {
            None
        } else {
            // SAFETY: catalog is non-null and valid.
            Some(unsafe { Catalog::from_raw(catalog) })
        }
    }

    /// Retrieves a configuration option's typed [`Value`] and effective
    /// [`ConfigOptionScope`] by name.
    ///
    /// Unlike [`config_option`][Self::config_option], this preserves the
    /// option's native `DuckDB` type (including SQL `NULL` values, which are
    /// returned as `Some((val, scope))` where `val.is_sql_null()` is `true`)
    /// and reports which scope the setting was resolved from.
    ///
    /// Returns `None` if `DuckDB` reports no value for `name` or an invalid
    /// scope.
    ///
    /// **Same missing-setting caveat as [`config_option`][Self::config_option]:**
    /// do not call this on an option name that may not exist against a
    /// debug-assertion build of `DuckDB`.
    #[must_use]
    pub fn config_option_value(&self, name: &CStr) -> Option<(Value, ConfigOptionScope)> {
        let mut scope: duckdb_config_option_scope = 0;
        // SAFETY: self.ctx is valid.
        let raw = unsafe {
            duckdb_client_context_get_config_option(self.ctx, name.as_ptr(), &raw mut scope)
        };
        if raw.is_null() {
            return None;
        }
        // SAFETY: `duckdb_client_context_get_config_option` returns an owned
        // `duckdb_value`; `Value` destroys it on drop.
        let value = unsafe { Value::from_raw(raw) };
        let parsed_scope = ConfigOptionScope::from_raw(scope)?;
        Some((value, parsed_scope))
    }

    /// Retrieves a configuration option value by name, rendered as text.
    ///
    /// Returns `None` when the option does not exist **or its value is SQL
    /// `NULL`** — the two are not distinguished. Use
    /// [`config_option_value`][Self::config_option_value] if you need to
    /// distinguish SQL `NULL`, preserve the typed [`Value`], or inspect the
    /// [`ConfigOptionScope`]. Several built-in settings are
    /// `NULL` until set (`enable_profiling`, for one), and so is an extension
    /// option after `SET my_option = NULL`. `DuckDB`'s `duckdb_get_varchar`
    /// throws on a `NULL` value from inside the C API, which used to abort the
    /// process; this checks `duckdb_is_null_value` first. A value that is not
    /// valid UTF-8 is also `None`.
    ///
    /// # Do not use this to probe for a setting that may not exist
    ///
    /// `DuckDB` 1.5.5's `duckdb_client_context_get_config_option` reads the
    /// lookup's scope before checking the lookup succeeded:
    ///
    /// ```text
    /// // src/main/capi/config_options-c.cpp
    /// switch (ctx.TryGetCurrentSetting(option_name, result).GetScope()) {
    ///
    /// // src/include/duckdb/main/setting_info.hpp
    /// SettingScope GetScope() {
    ///     D_ASSERT(scope != SettingScope::INVALID);
    /// ```
    ///
    /// A missing setting yields `SettingScope::INVALID`, so `GetScope()` trips
    /// that assertion. In a release `DuckDB` — what users run — `D_ASSERT`
    /// compiles out, the function's own `default:` branch handles `INVALID`,
    /// and this returns `None` as documented. Against a `DuckDB` built **with
    /// debug assertions**, the process aborts. Verified against 1.5.5.
    ///
    /// So this is safe for a setting you registered or know exists, and unsafe
    /// as an existence check. To ask whether a setting exists, use SQL, which
    /// has no such path:
    ///
    /// ```sql
    /// SELECT count(*) FROM duckdb_settings() WHERE name = 'my_setting';
    /// ```
    ///
    /// The C function has no `try`, so a built-in setting whose getter threw
    /// would abort the process too. None does in practice: every setting
    /// `duckdb_settings()` lists was read this way on 1.5.0 (150) and 1.5.5
    /// (157) without a throw, and the two 1.5.5 getters that can throw do so
    /// only for a state their `SET` handlers never store. An extension's own
    /// option has no getter.
    pub fn config_option(&self, name: &CStr) -> Option<String> {
        let mut scope: duckdb_config_option_scope = 0;
        // SAFETY: self.ctx is valid.
        let raw = unsafe {
            duckdb_client_context_get_config_option(self.ctx, name.as_ptr(), &raw mut scope)
        };
        if raw.is_null() {
            return None;
        }
        // SAFETY: `duckdb_client_context_get_config_option` returns an owned
        // `duckdb_value`; `Value` destroys it on drop.
        let value = unsafe { Value::from_raw(raw) };
        // `Value::as_str` checks `duckdb_is_null_value` before calling
        // `duckdb_get_varchar`, which would throw (and abort) on SQL NULL.
        value.as_str().ok()
    }

    /// Returns the connection ID associated with this client context.
    #[must_use]
    pub fn connection_id(&self) -> u64 {
        // SAFETY: self.ctx is valid.
        unsafe { duckdb_client_context_get_connection_id(self.ctx) }
    }
}

impl Drop for ClientContext {
    fn drop(&mut self) {
        if !self.ctx.is_null() {
            // SAFETY: self.ctx was obtained from a valid `DuckDB` API call.
            unsafe {
                duckdb_destroy_client_context(&raw mut self.ctx);
            }
        }
    }
}

crate::debug_repr::impl_handle_debug!(ClientContext.ctx);
